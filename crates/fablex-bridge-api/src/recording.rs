//! Bridge-level flight recorder (`RecordingBridge`) and deterministic player (`ReplayBridge`)
//! (`F-77`, §6.5).
//!
//! Recording sits directly on the [`EngineBridge`], [`GameplayBridge`], and [`ActuatorBridge`]
//! traits: every call, result, and delivered event is written as compact JSON Lines tagged
//! with the current frame number. Because the core counts time in frames and the Lua sandbox
//! has seeded PRNG and no wall-clock/filesystem access, replaying through [`ReplayBridge`]
//! reproduces identical event logs, co-save bytes, and supervisor decisions without the game.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::actors::ActorWorld;
use crate::actuators::{ActuatorBridge, ActuatorKind};
use crate::bridge::{EngineBridge, FableRpgBridge};
use crate::capabilities::CapabilitySet;
use crate::content::{ContentBridge, PersistenceBridge};
use crate::error::{BridgeError, BridgeResult};
use crate::gameplay::{GameplayBridge, TimeSkip, TimeSkipReason};
use crate::pattern::BytePattern;
use crate::types::{
    CallbackFn, CallbackHandle, GameBuildInfo, HookPoint, OverrideHandle, OverrideSource,
    PersistentActorId,
};
use crate::vpath::VPath;

/// Schema version tag emitted on the first line (`SessionHeader`) of a flight recording.
pub const FLIGHT_RECORD_SCHEMA: &str = "fablex.flight-record/1";

/// One JSONL record written by [`RecordingBridge`] and consumed by [`ReplayBridge`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlightRecord {
    /// Monotonic per-recording sequence number (starts at `1`).
    pub seq: u64,
    /// Frame number at the time this record was captured.
    pub frame: u64,
    /// Payload describing the bridge call, response, or timeline event.
    #[serde(flatten)]
    pub event: BridgeEvent,
}

/// Serializable time-skip record matching [`TimeSkip`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedTimeSkip {
    /// Clock before the jump (hours since day 1).
    pub from_hours: f64,
    /// Clock after the jump (hours since day 1).
    pub to_hours: f64,
    /// Reason string (`sleep`, `wait`, `fast_travel`, `other`).
    pub reason: String,
}

impl From<TimeSkip> for RecordedTimeSkip {
    fn from(ts: TimeSkip) -> Self {
        Self {
            from_hours: ts.from_hours,
            to_hours: ts.to_hours,
            reason: ts.reason.as_str().to_owned(),
        }
    }
}

impl From<&RecordedTimeSkip> for TimeSkip {
    fn from(r: &RecordedTimeSkip) -> Self {
        let reason = match r.reason.as_str() {
            "sleep" => TimeSkipReason::Sleep,
            "wait" => TimeSkipReason::Wait,
            "fast_travel" => TimeSkipReason::FastTravel,
            _ => TimeSkipReason::Other,
        };
        Self {
            from_hours: r.from_hours,
            to_hours: r.to_hours,
            reason,
        }
    }
}

/// Tagged bridge event recorded in a flight-recorder JSONL stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeEvent {
    /// Session metadata captured when [`RecordingBridge`] attaches.
    SessionHeader {
        /// Must equal [`FLIGHT_RECORD_SCHEMA`].
        schema: String,
        /// Game build identity reported by the underlying bridge.
        build_info: GameBuildInfo,
        /// Engine-side capabilities reported at start.
        capabilities: Vec<String>,
        /// Whether `query_gameplay()` returned `Some`.
        has_gameplay: bool,
        /// Whether `query_actuators()` returned `Some`.
        has_actuators: bool,
        /// Supported actuators reported by `ActuatorBridge::supported_actuators`, if any.
        #[serde(default)]
        supported_actuators: Vec<String>,
        /// Known item IDs reported by gameplay at start, if any.
        #[serde(default)]
        known_items: Vec<String>,
        /// Known stat IDs reported by gameplay at start, if any.
        #[serde(default)]
        known_stats: Vec<String>,
    },
    /// One frame tick driven by Present or the mock runner.
    Frame {
        /// Frame delta time in seconds.
        dt_seconds: f32,
    },
    /// Lifecycle transition (`on_init`, `on_world_pre_init`, `on_world_ready`, `on_shutdown`).
    Lifecycle {
        /// Lifecycle stage name.
        stage: String,
    },
    /// External event delivered into the core bus during the session.
    ExternalEvent {
        /// Event bus topic.
        topic: String,
        /// JSON payload.
        payload: JsonValue,
    },
    /// `EngineBridge::mount_virtual_override` call and result.
    MountOverride {
        /// Virtual asset path.
        vpath: String,
        /// Whether the mount succeeded.
        ok: bool,
        /// Handle returned on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<u64>,
        /// Error text on failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// `EngineBridge::unmount_virtual_override` call and result.
    UnmountOverride {
        /// Handle passed to unmount.
        handle: u64,
        /// Whether the unmount succeeded.
        ok: bool,
        /// Error text on failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// `EngineBridge::resolve_signature` call and result.
    ResolveSignature {
        /// Byte pattern string.
        pattern: String,
        /// Whether resolution succeeded.
        ok: bool,
        /// Resolved address on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<u64>,
        /// Error text on failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// `EngineBridge::register_callback` call and result.
    RegisterCallback {
        /// Hook point display name.
        hook_point: String,
        /// Callback priority.
        priority: i32,
        /// Whether registration succeeded.
        ok: bool,
        /// Handle returned on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<u64>,
    },
    /// `EngineBridge::unregister_callback` call.
    UnregisterCallback {
        /// Handle passed to unregister.
        handle: u64,
        /// Whether unregistration succeeded.
        ok: bool,
    },
    /// Any [`GameplayBridge`] method invocation and its result.
    GameplayCall {
        /// Method name (`player_health`, `set_player_health`, `add_item`, etc.).
        op: String,
        /// Input arguments serialized as JSON.
        args: JsonValue,
        /// Whether the call returned `Ok`.
        ok: bool,
        /// Return value serialized as JSON when `ok == true`.
        #[serde(default)]
        result: JsonValue,
        /// Error string when `ok == false`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Any [`ActuatorBridge::execute_actuator`] call and its result.
    ActuatorCall {
        /// Calling mod ID.
        mod_id: String,
        /// Canonical actuator name (e.g. `"AdjustGold"`).
        actuator: String,
        /// Validated JSON arguments passed to the bridge.
        args: JsonValue,
        /// Whether the bridge returned `Ok`.
        ok: bool,
        /// Returned JSON payload when `ok == true`.
        #[serde(default)]
        result: JsonValue,
        /// Error string when `ok == false`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// Destination receiving [`FlightRecord`] entries from [`RecordingBridge`].
pub trait RecordSink: Send + Sync {
    /// Appends one record to the sink. Must never panic.
    fn push(&self, record: FlightRecord);
}

/// In-memory [`RecordSink`] useful for headless mock sessions, `.fablex-repro` packing, and tests.
#[derive(Debug, Default)]
pub struct MemoryRecordSink {
    records: Mutex<Vec<FlightRecord>>,
}

impl MemoryRecordSink {
    /// Creates an empty [`MemoryRecordSink`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            records: Mutex::new(Vec::new()),
        }
    }

    /// Returns a cloned snapshot of all recorded [`FlightRecord`]s.
    #[must_use]
    pub fn records(&self) -> Vec<FlightRecord> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Encodes all recorded lines as UTF-8 JSON Lines (`\n`-terminated).
    #[must_use]
    pub fn to_jsonl(&self) -> String {
        encode_flight_records(&self.records())
    }
}

impl RecordSink for MemoryRecordSink {
    fn push(&self, record: FlightRecord) {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record);
    }
}

/// Serializes `records` into UTF-8 JSON Lines (one JSON object per line, LF line endings).
#[must_use]
pub fn encode_flight_records(records: &[FlightRecord]) -> String {
    let mut out = String::new();
    for rec in records {
        if let Ok(line) = serde_json::to_string(rec) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Parses a UTF-8 JSON Lines flight recording into [`FlightRecord`] values.
pub fn parse_flight_records(jsonl: &str) -> Result<Vec<FlightRecord>, String> {
    let mut out = Vec::new();
    for (idx, line) in jsonl.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: FlightRecord = serde_json::from_str(trimmed)
            .map_err(|e| format!("flight record line {}: {e}", idx + 1))?;
        out.push(rec);
    }
    Ok(out)
}

/// Bridge wrapper that delegates every call to `inner` while streaming structured
/// [`FlightRecord`] lines into a [`RecordSink`].
pub struct RecordingBridge<B: EngineBridge + ?Sized> {
    inner: Arc<B>,
    sink: Arc<dyn RecordSink>,
    frame: AtomicU64,
    seq: AtomicU64,
}

impl<B: EngineBridge + ?Sized> std::fmt::Debug for RecordingBridge<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordingBridge")
            .field("frame", &self.frame.load(Ordering::Relaxed))
            .field("seq", &self.seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl<B: EngineBridge + ?Sized> RecordingBridge<B> {
    /// Wraps `inner` and immediately emits a [`BridgeEvent::SessionHeader`] record.
    #[must_use]
    pub fn new(inner: Arc<B>, sink: Arc<dyn RecordSink>) -> Self {
        let wrapper = Self {
            inner,
            sink,
            frame: AtomicU64::new(0),
            seq: AtomicU64::new(0),
        };
        let caps: Vec<String> = wrapper
            .inner
            .capabilities()
            .iter()
            .map(str::to_owned)
            .collect();
        let gp = wrapper.inner.query_gameplay();
        let act = wrapper.inner.query_actuators();
        let known_items = gp.map(GameplayBridge::known_item_ids).unwrap_or_default();
        let known_stats = gp.map(GameplayBridge::known_stat_ids).unwrap_or_default();
        let supported_actuators = act
            .map(|a| {
                a.supported_actuators()
                    .into_iter()
                    .map(|k| k.name().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        wrapper.emit(BridgeEvent::SessionHeader {
            schema: FLIGHT_RECORD_SCHEMA.to_owned(),
            build_info: wrapper.inner.build_info(),
            capabilities: caps,
            has_gameplay: gp.is_some(),
            has_actuators: act.is_some(),
            supported_actuators,
            known_items,
            known_stats,
        });
        wrapper
    }

    /// Returns a reference to the wrapped inner bridge.
    #[must_use]
    pub fn inner(&self) -> &Arc<B> {
        &self.inner
    }

    /// Updates the frame number attached to subsequent records without emitting a `Frame` event.
    pub fn set_frame(&self, frame: u64) {
        self.frame.store(frame, Ordering::Release);
    }

    /// Returns the most recently set frame number.
    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.frame.load(Ordering::Acquire)
    }

    /// Advances the recorded frame counter and emits a [`BridgeEvent::Frame`] timeline record.
    pub fn record_frame(&self, frame: u64, dt_seconds: f32) {
        self.frame.store(frame, Ordering::Release);
        self.emit(BridgeEvent::Frame { dt_seconds });
    }

    /// Emits a [`BridgeEvent::Lifecycle`] timeline record (e.g. `"on_world_ready"`).
    pub fn record_lifecycle(&self, stage: impl Into<String>) {
        self.emit(BridgeEvent::Lifecycle {
            stage: stage.into(),
        });
    }

    /// Emits a [`BridgeEvent::ExternalEvent`] timeline record.
    pub fn record_external_event(&self, topic: impl Into<String>, payload: JsonValue) {
        self.emit(BridgeEvent::ExternalEvent {
            topic: topic.into(),
            payload,
        });
    }

    fn emit(&self, event: BridgeEvent) {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let frame = self.frame.load(Ordering::Acquire);
        self.sink.push(FlightRecord { seq, frame, event });
    }
}

impl<B: EngineBridge + ?Sized> EngineBridge for RecordingBridge<B> {
    fn build_info(&self) -> GameBuildInfo {
        self.inner.build_info()
    }

    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        let res = self.inner.mount_virtual_override(vpath, source);
        match &res {
            Ok(h) => self.emit(BridgeEvent::MountOverride {
                vpath: vpath.as_str().to_owned(),
                ok: true,
                handle: Some(h.raw()),
                error: None,
            }),
            Err(e) => self.emit(BridgeEvent::MountOverride {
                vpath: vpath.as_str().to_owned(),
                ok: false,
                handle: None,
                error: Some(e.to_string()),
            }),
        }
        res
    }

    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        let res = self.inner.unmount_virtual_override(handle);
        match &res {
            Ok(()) => self.emit(BridgeEvent::UnmountOverride {
                handle: handle.raw(),
                ok: true,
                error: None,
            }),
            Err(e) => self.emit(BridgeEvent::UnmountOverride {
                handle: handle.raw(),
                ok: false,
                error: Some(e.to_string()),
            }),
        }
        res
    }

    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        let res = self.inner.resolve_signature(pattern);
        match &res {
            Ok(addr) => self.emit(BridgeEvent::ResolveSignature {
                pattern: pattern.to_string(),
                ok: true,
                address: Some(*addr as u64),
                error: None,
            }),
            Err(e) => self.emit(BridgeEvent::ResolveSignature {
                pattern: pattern.to_string(),
                ok: false,
                address: None,
                error: Some(e.to_string()),
            }),
        }
        res
    }

    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        let hp_label = format!("{hook_point:?}");
        let res = self.inner.register_callback(hook_point, priority, cb);
        self.emit(BridgeEvent::RegisterCallback {
            hook_point: hp_label,
            priority,
            ok: res.is_ok(),
            handle: res.as_ref().ok().map(|h| h.raw()),
        });
        res
    }

    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        let res = self.inner.unregister_callback(handle);
        self.emit(BridgeEvent::UnregisterCallback {
            handle: handle.raw(),
            ok: res.is_ok(),
        });
        res
    }

    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        self.inner.query_rpg_domain()
    }

    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        self.inner
            .query_gameplay()
            .map(|_| self as &dyn GameplayBridge)
    }

    fn query_content(&self) -> Option<&dyn ContentBridge> {
        self.inner.query_content()
    }

    fn query_persistence(&self) -> Option<&dyn PersistenceBridge> {
        self.inner.query_persistence()
    }

    fn capabilities(&self) -> CapabilitySet {
        self.inner.capabilities()
    }

    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>> {
        self.inner.live_actor_ids()
    }

    fn actor_world(&self) -> Option<&dyn ActorWorld> {
        self.inner.actor_world()
    }

    /// Passed through and not recorded, like the actor world.
    fn query_records(&self) -> Option<&dyn crate::records::WorldRecords> {
        self.inner.query_records()
    }

    fn query_actuators(&self) -> Option<&dyn ActuatorBridge> {
        self.inner
            .query_actuators()
            .map(|_| self as &dyn ActuatorBridge)
    }
}

impl<B: EngineBridge + ?Sized> GameplayBridge for RecordingBridge<B> {
    fn supports(&self, op: crate::gameplay::GameplayOp) -> bool {
        self.inner.query_gameplay().is_some_and(|g| g.supports(op))
    }

    fn player_health(&self) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.player_health();
        self.record_gp("player_health", json!({}), &res, |v| json!(v));
        res
    }

    fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.set_player_health(health);
        self.record_gp(
            "set_player_health",
            json!({ "health": health }),
            &res,
            |v| json!(v),
        );
        res
    }

    fn player_max_health(&self) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.player_max_health();
        self.record_gp("player_max_health", json!({}), &res, |v| json!(v));
        res
    }

    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.set_player_max_health(max_health);
        self.record_gp(
            "set_player_max_health",
            json!({ "max_health": max_health }),
            &res,
            |()| JsonValue::Null,
        );
        res
    }

    fn damage_multiplier(&self) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.damage_multiplier();
        self.record_gp("damage_multiplier", json!({}), &res, |v| json!(v));
        res
    }

    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.set_damage_multiplier(multiplier);
        self.record_gp(
            "set_damage_multiplier",
            json!({ "multiplier": multiplier }),
            &res,
            |()| JsonValue::Null,
        );
        res
    }

    fn god_mode(&self) -> BridgeResult<bool> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.god_mode();
        self.record_gp("god_mode", json!({}), &res, |v| json!(v));
        res
    }

    fn set_god_mode(&self, enabled: bool) -> BridgeResult<()> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.set_god_mode(enabled);
        self.record_gp("set_god_mode", json!({ "enabled": enabled }), &res, |()| {
            JsonValue::Null
        });
        res
    }

    fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.add_item(item_id, count);
        self.record_gp(
            "add_item",
            json!({ "item_id": item_id, "count": count }),
            &res,
            |v| json!(v),
        );
        res
    }

    fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.remove_item(item_id, count);
        self.record_gp(
            "remove_item",
            json!({ "item_id": item_id, "count": count }),
            &res,
            |v| json!(v),
        );
        res
    }

    fn item_count(&self, item_id: &str) -> BridgeResult<u32> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.item_count(item_id);
        self.record_gp("item_count", json!({ "item_id": item_id }), &res, |v| {
            json!(v)
        });
        res
    }

    fn known_item_ids(&self) -> Vec<String> {
        self.inner
            .query_gameplay()
            .map(GameplayBridge::known_item_ids)
            .unwrap_or_default()
    }

    fn stat(&self, stat_id: &str) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.stat(stat_id);
        self.record_gp("stat", json!({ "stat_id": stat_id }), &res, |v| json!(v));
        res
    }

    fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.set_stat(stat_id, value);
        self.record_gp(
            "set_stat",
            json!({ "stat_id": stat_id, "value": value }),
            &res,
            |()| JsonValue::Null,
        );
        res
    }

    fn known_stat_ids(&self) -> Vec<String> {
        self.inner
            .query_gameplay()
            .map(GameplayBridge::known_stat_ids)
            .unwrap_or_default()
    }

    fn game_time_hours(&self) -> BridgeResult<f64> {
        let gp = self.inner.query_gameplay().ok_or_else(gp_unavail)?;
        let res = gp.game_time_hours();
        self.record_gp("game_time_hours", json!({}), &res, |v| json!(v));
        res
    }

    fn take_time_skips(&self) -> Vec<TimeSkip> {
        let Some(gp) = self.inner.query_gameplay() else {
            return Vec::new();
        };
        let skips = gp.take_time_skips();
        let encoded: Vec<RecordedTimeSkip> = skips.iter().copied().map(Into::into).collect();
        self.emit(BridgeEvent::GameplayCall {
            op: "take_time_skips".to_owned(),
            args: json!({}),
            ok: true,
            result: serde_json::to_value(&encoded).unwrap_or(JsonValue::Array(Vec::new())),
            error: None,
        });
        skips
    }

    fn forget_time_skips(&self) {
        if let Some(gp) = self.inner.query_gameplay() {
            gp.forget_time_skips();
        }
    }
}

impl<B: EngineBridge + ?Sized> RecordingBridge<B> {
    fn record_gp<T>(
        &self,
        op: &str,
        args: JsonValue,
        res: &BridgeResult<T>,
        enc: impl Fn(&T) -> JsonValue,
    ) {
        match res {
            Ok(v) => self.emit(BridgeEvent::GameplayCall {
                op: op.to_owned(),
                args,
                ok: true,
                result: enc(v),
                error: None,
            }),
            Err(e) => self.emit(BridgeEvent::GameplayCall {
                op: op.to_owned(),
                args,
                ok: false,
                result: JsonValue::Null,
                error: Some(e.to_string()),
            }),
        }
    }
}

impl<B: EngineBridge + ?Sized> ActuatorBridge for RecordingBridge<B> {
    fn supported_actuators(&self) -> Vec<ActuatorKind> {
        self.inner
            .query_actuators()
            .map(ActuatorBridge::supported_actuators)
            .unwrap_or_default()
    }

    fn execute_actuator(
        &self,
        mod_id: &str,
        kind: ActuatorKind,
        args: &JsonValue,
    ) -> BridgeResult<JsonValue> {
        let act = self.inner.query_actuators().ok_or_else(act_unavail)?;
        let res = act.execute_actuator(mod_id, kind, args);
        match &res {
            Ok(val) => self.emit(BridgeEvent::ActuatorCall {
                mod_id: mod_id.to_owned(),
                actuator: kind.name().to_owned(),
                args: args.clone(),
                ok: true,
                result: val.clone(),
                error: None,
            }),
            Err(e) => self.emit(BridgeEvent::ActuatorCall {
                mod_id: mod_id.to_owned(),
                actuator: kind.name().to_owned(),
                args: args.clone(),
                ok: false,
                result: JsonValue::Null,
                error: Some(e.to_string()),
            }),
        }
        res
    }
}

fn gp_unavail() -> BridgeError {
    BridgeError::GameplayUnavailable {
        feature: "gameplay",
        reason: "inner bridge has no gameplay surface".to_owned(),
    }
}

fn act_unavail() -> BridgeError {
    BridgeError::GameplayUnavailable {
        feature: "actuators",
        reason: "inner bridge has no actuator surface".to_owned(),
    }
}

/// One timeline step extracted from a flight recording for deterministic playback.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplayStep {
    /// Lifecycle stage callback (`on_init`, `on_world_pre_init`, `on_world_ready`, `on_shutdown`).
    Lifecycle {
        /// Recorded frame number.
        frame: u64,
        /// Stage name.
        stage: String,
    },
    /// Frame tick with exact recorded delta time.
    Frame {
        /// Recorded frame number.
        frame: u64,
        /// Delta time in seconds.
        dt_seconds: f32,
    },
    /// External event delivered into the core event bus.
    ExternalEvent {
        /// Recorded frame number.
        frame: u64,
        /// Event topic.
        topic: String,
        /// Event JSON payload.
        payload: JsonValue,
    },
}

// Flight record v1 stores the displayed error, not its Rust variant. Recover a
// refusal only when the recorded request reproduces the exact diagnostic. No
// archive string becomes a static identifier or an input to an engine call.
fn recorded_response(
    op: &str,
    args: &JsonValue,
    ok: bool,
    result: &JsonValue,
    error: Option<&str>,
) -> BridgeResult<JsonValue> {
    if ok {
        return Ok(result.clone());
    }
    let Some(message) = error else {
        return Err(BridgeError::GameplayUnavailable {
            feature: "replay",
            reason: format!("recorded '{op}' error"),
        });
    };
    if let Some(err) = request_refusal(op, args, message) {
        if err.to_string() == message {
            return Err(err);
        }
    }

    // Preserve unavailable reasons without wrapping the original Display text
    // twice. Only feature names from the bridge contract are eligible.
    let feature = match op {
        "item_count" | "add_item" | "remove_item" => "inventory",
        "stat" | "set_stat" => "stats",
        "game_time_hours" | "take_time_skips" => "world.time",
        _ => ActuatorKind::parse(op).map_or("player", ActuatorKind::capability_name),
    };
    for feature in [feature, "gameplay", "actuators"] {
        let prefix = BridgeError::GameplayUnavailable {
            feature,
            reason: String::new(),
        }
        .to_string();
        if let Some(reason) = message.strip_prefix(&prefix) {
            return Err(BridgeError::GameplayUnavailable {
                feature,
                reason: reason.to_owned(),
            });
        }
    }
    Err(BridgeError::GameplayUnavailable {
        feature: "replay",
        reason: message.to_owned(),
    })
}

fn request_refusal(op: &str, args: &JsonValue, message: &str) -> Option<BridgeError> {
    use crate::gameplay::{
        validate_damage_multiplier, validate_gameplay_id, validate_health, validate_item_count,
        validate_max_health, validate_stat_value,
    };
    let number = |field: &str, validate: fn(f64) -> BridgeResult<f64>| {
        let value = args.get(field)?;
        if value.is_null() {
            // JSON encodes non-finite floating-point arguments as null.
            return [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
                .into_iter()
                .filter_map(|n| validate(n).err())
                .find(|e| e.to_string() == message);
        }
        validate(value.as_f64()?).err()
    };
    match op {
        "set_player_health" => number("health", validate_health),
        "set_player_max_health" => number("max_health", validate_max_health),
        "set_damage_multiplier" => number("multiplier", validate_damage_multiplier),
        "AdjustGold" => match args["amount"].as_i64() {
            Some(amount) => crate::actuators::validate_gold_change(amount).err(),
            None => Some(BridgeError::InvalidArgument {
                param: "amount",
                reason: "expected integer".into(),
            }),
        },
        "item_count" | "add_item" | "remove_item" | "SpawnItem" | "stat" | "set_stat"
        | "ModifyStat" => {
            let (param, kind) = match op {
                "stat" | "set_stat" | "ModifyStat" => ("stat_id", "stat"),
                _ => ("item_id", "item"),
            };
            let id = args[param].as_str().unwrap_or_default();
            if let Err(err) = validate_gameplay_id(param, id) {
                return Some(err);
            }
            let unknown = BridgeError::UnknownGameplayId {
                kind,
                id: id.to_owned(),
            };
            if unknown.to_string() == message {
                return Some(unknown);
            }
            match op {
                "add_item" | "remove_item" | "SpawnItem" => {
                    validate_item_count(u32::try_from(args["count"].as_u64()?).ok()?).err()
                }
                "set_stat" | "ModifyStat" => number("value", validate_stat_value),
                _ => None,
            }
        }
        _ => None,
    }
}

#[derive(Debug, Default)]
struct ReplayQueues {
    mounts: VecDeque<(bool, Option<u64>, Option<String>)>,
    unmounts: VecDeque<(bool, Option<String>)>,
    signatures: VecDeque<(bool, Option<u64>, Option<String>)>,
    gameplay: VecDeque<(String, BridgeResult<JsonValue>)>,
    actuators: VecDeque<(String, BridgeResult<JsonValue>)>,
    next_cb_handle: u64,
}

/// Deterministic [`EngineBridge`] + [`GameplayBridge`] + [`ActuatorBridge`] that answers every
/// call from a recorded [`FlightRecord`] stream without touching any game or mock backend.
#[derive(Debug)]
pub struct ReplayBridge {
    build_info: GameBuildInfo,
    capabilities: CapabilitySet,
    has_gameplay: bool,
    has_actuators: bool,
    supported_actuators: Vec<ActuatorKind>,
    known_items: Vec<String>,
    known_stats: Vec<String>,
    steps: Vec<ReplayStep>,
    first_frame: u64,
    last_frame: u64,
    queues: Mutex<ReplayQueues>,
}

impl ReplayBridge {
    /// Builds a [`ReplayBridge`] from a slice of [`FlightRecord`]s.
    pub fn from_records(records: &[FlightRecord]) -> Result<Self, String> {
        let mut build_info = GameBuildInfo::default();
        let mut capabilities = CapabilitySet::new();
        let mut has_gameplay = false;
        let mut has_actuators = false;
        let mut supported_actuators = Vec::new();
        let mut known_items = Vec::new();
        let mut known_stats = Vec::new();
        let mut steps = Vec::new();
        let mut queues = ReplayQueues {
            next_cb_handle: 1,
            ..ReplayQueues::default()
        };
        let mut first_frame: Option<u64> = None;
        let mut last_frame = 0u64;

        for rec in records {
            match &rec.event {
                BridgeEvent::SessionHeader {
                    schema,
                    build_info: bi,
                    capabilities: caps,
                    has_gameplay: hg,
                    has_actuators: ha,
                    supported_actuators: sa,
                    known_items: ki,
                    known_stats: ks,
                } => {
                    if schema != FLIGHT_RECORD_SCHEMA {
                        return Err(format!(
                            "unsupported flight record schema '{schema}' (expected '{FLIGHT_RECORD_SCHEMA}')"
                        ));
                    }
                    build_info = bi.clone();
                    let mut set = CapabilitySet::new();
                    for c in caps {
                        set.insert(c);
                    }
                    capabilities = set;
                    has_gameplay = *hg;
                    has_actuators = *ha;
                    supported_actuators =
                        sa.iter().filter_map(|s| ActuatorKind::parse(s)).collect();
                    known_items = ki.clone();
                    known_stats = ks.clone();
                }
                BridgeEvent::Frame { dt_seconds } => {
                    if first_frame.is_none() {
                        first_frame = Some(rec.frame);
                    }
                    last_frame = rec.frame;
                    steps.push(ReplayStep::Frame {
                        frame: rec.frame,
                        dt_seconds: *dt_seconds,
                    });
                }
                BridgeEvent::Lifecycle { stage } => {
                    steps.push(ReplayStep::Lifecycle {
                        frame: rec.frame,
                        stage: stage.clone(),
                    });
                }
                BridgeEvent::ExternalEvent { topic, payload } => {
                    steps.push(ReplayStep::ExternalEvent {
                        frame: rec.frame,
                        topic: topic.clone(),
                        payload: payload.clone(),
                    });
                }
                BridgeEvent::MountOverride {
                    ok, handle, error, ..
                } => {
                    queues.mounts.push_back((*ok, *handle, error.clone()));
                }
                BridgeEvent::UnmountOverride { ok, error, .. } => {
                    queues.unmounts.push_back((*ok, error.clone()));
                }
                BridgeEvent::ResolveSignature {
                    ok, address, error, ..
                } => {
                    queues.signatures.push_back((*ok, *address, error.clone()));
                }
                BridgeEvent::RegisterCallback { .. } | BridgeEvent::UnregisterCallback { .. } => {}
                BridgeEvent::GameplayCall {
                    op,
                    args,
                    ok,
                    result,
                    error,
                } => {
                    queues.gameplay.push_back((
                        op.clone(),
                        recorded_response(op, args, *ok, result, error.as_deref()),
                    ));
                }
                BridgeEvent::ActuatorCall {
                    actuator,
                    args,
                    ok,
                    result,
                    error,
                    ..
                } => {
                    queues.actuators.push_back((
                        actuator.clone(),
                        recorded_response(actuator, args, *ok, result, error.as_deref()),
                    ));
                }
            }
        }

        Ok(Self {
            build_info,
            capabilities,
            has_gameplay,
            has_actuators,
            supported_actuators,
            known_items,
            known_stats,
            steps,
            first_frame: first_frame.unwrap_or(0),
            last_frame,
            queues: Mutex::new(queues),
        })
    }

    /// Parses UTF-8 JSON Lines and constructs a [`ReplayBridge`].
    pub fn from_jsonl(jsonl: &str) -> Result<Self, String> {
        let records = parse_flight_records(jsonl)?;
        Self::from_records(&records)
    }

    /// Ordered timeline steps recorded during the session (`Lifecycle`, `Frame`, `ExternalEvent`).
    #[must_use]
    pub fn replay_steps(&self) -> &[ReplayStep] {
        &self.steps
    }

    /// First and last recorded frame numbers.
    #[must_use]
    pub const fn frame_range(&self) -> (u64, u64) {
        (self.first_frame, self.last_frame)
    }

    /// Number of unconsumed gameplay + actuator call responses left in the replay queue.
    #[must_use]
    pub fn remaining_recorded_calls(&self) -> usize {
        let q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        q.gameplay.len() + q.actuators.len()
    }

    fn pop_gp(&self, expected_op: &str) -> BridgeResult<JsonValue> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let Some((op, response)) = q.gameplay.pop_front() else {
            return Err(BridgeError::GameplayUnavailable {
                feature: "replay",
                reason: format!(
                    "flight replay exhausted while expecting gameplay op '{expected_op}'"
                ),
            });
        };
        if op != expected_op {
            return Err(BridgeError::GameplayUnavailable {
                feature: "replay",
                reason: format!(
                    "flight replay diverged: expected gameplay op '{expected_op}', recording has '{op}'"
                ),
            });
        }
        response
    }
}

impl EngineBridge for ReplayBridge {
    fn build_info(&self) -> GameBuildInfo {
        self.build_info.clone()
    }

    fn mount_virtual_override(
        &self,
        _vpath: &VPath,
        _source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        match q.mounts.pop_front() {
            Some((true, Some(h), _)) => Ok(OverrideHandle(h)),
            Some((_, _, err)) => Err(BridgeError::InvalidArgument {
                param: "vpath",
                reason: err.unwrap_or_else(|| "recorded mount failure".to_owned()),
            }),
            None => Ok(OverrideHandle(1)),
        }
    }

    fn unmount_virtual_override(&self, _handle: OverrideHandle) -> BridgeResult<()> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        match q.unmounts.pop_front() {
            Some((true, _)) | None => Ok(()),
            Some((false, err)) => Err(BridgeError::InvalidArgument {
                param: "handle",
                reason: err.unwrap_or_else(|| "recorded unmount failure".to_owned()),
            }),
        }
    }

    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        match q.signatures.pop_front() {
            Some((true, Some(addr), _)) => Ok(addr as usize),
            _ => Err(BridgeError::SignatureUnresolved {
                pattern: pattern.to_string(),
            }),
        }
    }

    fn register_callback(
        &self,
        _hook_point: HookPoint,
        _priority: i32,
        _cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let h = q.next_cb_handle;
        q.next_cb_handle = q.next_cb_handle.saturating_add(1);
        Ok(CallbackHandle(h))
    }

    fn unregister_callback(&self, _handle: CallbackHandle) -> BridgeResult<()> {
        Ok(())
    }

    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        None
    }

    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        self.has_gameplay.then_some(self as &dyn GameplayBridge)
    }

    fn capabilities(&self) -> CapabilitySet {
        self.capabilities.clone()
    }

    fn query_actuators(&self) -> Option<&dyn ActuatorBridge> {
        self.has_actuators.then_some(self as &dyn ActuatorBridge)
    }
}

impl GameplayBridge for ReplayBridge {
    fn player_health(&self) -> BridgeResult<f64> {
        self.pop_gp("player_health")?
            .as_f64()
            .ok_or_else(bad_replay_val)
    }

    fn set_player_health(&self, _health: f64) -> BridgeResult<f64> {
        self.pop_gp("set_player_health")?
            .as_f64()
            .ok_or_else(bad_replay_val)
    }

    fn player_max_health(&self) -> BridgeResult<f64> {
        self.pop_gp("player_max_health")?
            .as_f64()
            .ok_or_else(bad_replay_val)
    }

    fn set_player_max_health(&self, _max_health: f64) -> BridgeResult<()> {
        let _ = self.pop_gp("set_player_max_health")?;
        Ok(())
    }

    fn damage_multiplier(&self) -> BridgeResult<f64> {
        self.pop_gp("damage_multiplier")?
            .as_f64()
            .ok_or_else(bad_replay_val)
    }

    fn set_damage_multiplier(&self, _multiplier: f64) -> BridgeResult<()> {
        let _ = self.pop_gp("set_damage_multiplier")?;
        Ok(())
    }

    fn god_mode(&self) -> BridgeResult<bool> {
        self.pop_gp("god_mode")?
            .as_bool()
            .ok_or_else(bad_replay_val)
    }

    fn set_god_mode(&self, _enabled: bool) -> BridgeResult<()> {
        let _ = self.pop_gp("set_god_mode")?;
        Ok(())
    }

    fn add_item(&self, _item_id: &str, _count: u32) -> BridgeResult<u32> {
        self.pop_gp("add_item")?
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(bad_replay_val)
    }

    fn remove_item(&self, _item_id: &str, _count: u32) -> BridgeResult<u32> {
        self.pop_gp("remove_item")?
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(bad_replay_val)
    }

    fn item_count(&self, _item_id: &str) -> BridgeResult<u32> {
        self.pop_gp("item_count")?
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(bad_replay_val)
    }

    fn known_item_ids(&self) -> Vec<String> {
        self.known_items.clone()
    }

    fn stat(&self, _stat_id: &str) -> BridgeResult<f64> {
        self.pop_gp("stat")?.as_f64().ok_or_else(bad_replay_val)
    }

    fn set_stat(&self, _stat_id: &str, _value: f64) -> BridgeResult<()> {
        let _ = self.pop_gp("set_stat")?;
        Ok(())
    }

    fn known_stat_ids(&self) -> Vec<String> {
        self.known_stats.clone()
    }

    fn game_time_hours(&self) -> BridgeResult<f64> {
        self.pop_gp("game_time_hours")?
            .as_f64()
            .ok_or_else(bad_replay_val)
    }

    fn take_time_skips(&self) -> Vec<TimeSkip> {
        let Ok(val) = self.pop_gp("take_time_skips") else {
            return Vec::new();
        };
        serde_json::from_value::<Vec<RecordedTimeSkip>>(val)
            .unwrap_or_default()
            .iter()
            .map(TimeSkip::from)
            .collect()
    }
}

impl ActuatorBridge for ReplayBridge {
    fn supported_actuators(&self) -> Vec<ActuatorKind> {
        self.supported_actuators.clone()
    }

    fn execute_actuator(
        &self,
        _mod_id: &str,
        kind: ActuatorKind,
        _args: &JsonValue,
    ) -> BridgeResult<JsonValue> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let Some((name, response)) = q.actuators.pop_front() else {
            return Err(BridgeError::GameplayUnavailable {
                feature: "replay",
                reason: format!(
                    "flight replay exhausted while expecting actuator '{}'",
                    kind.name()
                ),
            });
        };
        if name != kind.name() {
            return Err(BridgeError::GameplayUnavailable {
                feature: "replay",
                reason: format!(
                    "flight replay diverged: expected actuator '{}', recording has '{name}'",
                    kind.name()
                ),
            });
        }
        response
    }
}

fn bad_replay_val() -> BridgeError {
    BridgeError::GameplayUnavailable {
        feature: "replay",
        reason: "malformed value in flight recording".to_owned(),
    }
}

#[cfg(all(test, feature = "mock"))]
mod tests {
    use super::*;
    use crate::MockEngineBridge;

    #[test]
    fn replay_recovers_typed_refusals_and_unavailability_from_v1_requests() {
        let failures = |bridge: &dyn EngineBridge| {
            let gp = bridge.query_gameplay().unwrap();
            let act = bridge.query_actuators().unwrap();
            let request = |kind, args| act.execute_actuator("probe", kind, &args).unwrap_err();
            vec![
                gp.item_count("fable:missing").unwrap_err(),
                gp.stat("fable:missing").unwrap_err(),
                gp.add_item("fable:gold", 0).unwrap_err(),
                gp.set_player_health(-1.5).unwrap_err(),
                gp.set_damage_multiplier(f64::NAN).unwrap_err(),
                gp.set_stat("invalid", 1.0).unwrap_err(),
                request(
                    ActuatorKind::SpawnItem,
                    json!({"item_id":"fable:missing", "count":1}),
                ),
                request(
                    ActuatorKind::ModifyStat,
                    json!({"stat_id":"fable:missing", "value":2}),
                ),
                request(ActuatorKind::AdjustGold, json!({"amount":false})),
                request(ActuatorKind::AdjustGold, json!({"amount":1_000_000})),
                request(ActuatorKind::SetNpcAttitude, json!({})),
            ]
        };
        let sink = Arc::new(MemoryRecordSink::new());
        let bridge = RecordingBridge::new(
            Arc::new(MockEngineBridge::new().with_mock_gameplay()),
            sink.clone(),
        );
        let recorded = failures(&bridge);
        assert!(matches!(
            recorded[0],
            BridgeError::UnknownGameplayId { kind: "item", .. }
        ));
        assert!(matches!(
            recorded[1],
            BridgeError::UnknownGameplayId { kind: "stat", .. }
        ));
        assert!(matches!(recorded[2], BridgeError::InvalidArgument { .. }));
        assert!(matches!(
            recorded.last(),
            Some(BridgeError::GameplayUnavailable {
                feature: "actuator.set_npc_attitude",
                ..
            })
        ));
        let replay = ReplayBridge::from_jsonl(&sink.to_jsonl()).unwrap();
        assert_eq!(failures(&replay), recorded);
        assert_eq!(replay.remaining_recorded_calls(), 0);

        // A message for a different ID cannot turn this request into a typed refusal.
        let mut records = sink.records();
        let BridgeEvent::GameplayCall { args, .. } = &mut records[1].event else {
            unreachable!()
        };
        args["item_id"] = json!("fable:other");
        let replay = ReplayBridge::from_records(&records).unwrap();
        assert!(matches!(
            replay.item_count("fable:other"),
            Err(BridgeError::GameplayUnavailable {
                feature: "replay",
                ..
            })
        ));
    }

    #[test]
    fn recording_and_replay_bridge_round_trip_gameplay_and_actuators() {
        let sink = Arc::new(MemoryRecordSink::new());
        let mock = Arc::new(MockEngineBridge::new().with_mock_actuators());
        let rec = RecordingBridge::new(mock, Arc::clone(&sink) as Arc<dyn RecordSink>);

        rec.record_lifecycle("on_world_ready");
        rec.record_frame(1, 1.0 / 60.0);
        let h0 = rec.query_gameplay().unwrap().player_health().unwrap();
        let act = rec
            .query_actuators()
            .unwrap()
            .execute_actuator(
                "test_mod",
                ActuatorKind::AdjustGold,
                &json!({ "amount": 25 }),
            )
            .unwrap();
        let gold = rec
            .query_gameplay()
            .unwrap()
            .item_count("fable:gold")
            .unwrap();

        let jsonl = sink.to_jsonl();
        let replay = ReplayBridge::from_jsonl(&jsonl).expect("parse replay");
        assert_eq!(replay.replay_steps().len(), 2);
        assert_eq!(
            replay.query_gameplay().unwrap().player_health().unwrap(),
            h0
        );
        assert_eq!(
            replay
                .query_actuators()
                .unwrap()
                .execute_actuator(
                    "test_mod",
                    ActuatorKind::AdjustGold,
                    &json!({ "amount": 25 })
                )
                .unwrap(),
            act
        );
        assert_eq!(
            replay
                .query_gameplay()
                .unwrap()
                .item_count("fable:gold")
                .unwrap(),
            gold
        );
        assert_eq!(replay.remaining_recorded_calls(), 0);
    }
}
