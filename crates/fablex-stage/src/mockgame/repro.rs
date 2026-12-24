//! Only the headless runner owns this fixture. A generic replay has no RPG or actor backend.
use std::sync::{Arc, Mutex};

use fablex_bridge_api::{
    parse_flight_records, ActorWorld, ActuatorBridge, BridgeEvent, BridgeResult, BytePattern,
    CallbackFn, CallbackHandle, CapabilitySet, ContentBridge, EngineBridge, FableRpgBridge,
    FlightRecord, GameBuildInfo, GameplayBridge, HookPoint, MemoryRecordSink, MockEngineBridge,
    OverrideHandle, OverrideSource, PersistenceBridge, PersistentActorId, RecordSink,
    RecordingBridge, ReplayBridge, VPath,
};
use fablex_scene::{ContentRegistry, ResolvedMod};

use super::{load_mock_content, MockLogLine, MockReport};
use crate::flight_recorder::LoadedRepro;

const PROFILE: &str = "fablex.mock/1";

#[derive(serde::Serialize, serde::Deserialize)]
struct Evidence {
    mock_profile: String,
    bridge_blake3: String,
    initial_cosave_blake3: String,
    final_cosave_blake3: String,
    events_blake3: String,
    supervisor_blake3: String,
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn json_digest(value: &impl serde::Serialize) -> String {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, value).expect("serializable mock report");
    hash.finalize().to_hex().to_string()
}

pub(super) fn settings(bridge: &str, initial: &[u8], report: &MockReport) -> String {
    toml::to_string(&Evidence {
        mock_profile: PROFILE.into(),
        bridge_blake3: digest(bridge.as_bytes()),
        initial_cosave_blake3: digest(initial),
        final_cosave_blake3: digest(&report.final_cosave_bytes),
        events_blake3: json_digest(&report.event_log),
        supervisor_blake3: json_digest(&report.supervisor_events),
    })
    .expect("flat mock profile with string fields")
}

// RecordingBridge already knows how to represent each request. Stream those
// requests into a digest instead of retaining another copy of the recording.
// Compare success, not error text: replay wraps bridge errors in its own type.
#[derive(Default)]
struct Requests(Mutex<blake3::Hasher>);

impl Requests {
    fn observe(&self, record: &FlightRecord) {
        let (owner, op, args, ok) = match &record.event {
            BridgeEvent::GameplayCall { op, args, ok, .. } => (None, op, args, ok),
            BridgeEvent::ActuatorCall {
                mod_id,
                actuator,
                args,
                ok,
                ..
            } => (Some(mod_id), actuator, args, ok),
            _ => return,
        };
        let mut hash = self.0.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_writer(&mut *hash, &(record.frame, owner, op, args, ok))
            .expect("serializable bridge request");
    }

    fn digest(&self) -> blake3::Hash {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).finalize()
    }
}

impl RecordSink for Requests {
    fn push(&self, record: FlightRecord) {
        self.observe(&record);
    }
}

pub(super) struct MockReplay {
    fixture: Arc<MockEngineBridge>,
    pub(super) calls: RecordingBridge<ReplayBridge>,
    expected: blake3::Hash,
    observed: Arc<Requests>,
    evidence: Option<Evidence>,
}

impl MockReplay {
    pub(super) fn open(
        archive: &LoadedRepro,
        mods: &[ResolvedMod],
        report: &mut MockReport,
    ) -> Result<(Self, ContentRegistry), String> {
        if archive.manifest.exe_sha256 != "0".repeat(64) {
            return Err("mock replay requires a synthetic build".into());
        }
        let evidence = if archive.settings_toml.trim().is_empty() {
            None // Legacy mock archives must still match the exact fixture header below.
        } else {
            let meta: Evidence = toml::from_str(&archive.settings_toml)
                .map_err(|_| "invalid mock replay settings")?;
            if meta.mock_profile != PROFILE {
                return Err("unsupported mock replay profile".into());
            }
            if meta.bridge_blake3 != digest(archive.bridge_jsonl.as_bytes())
                || meta.initial_cosave_blake3 != digest(&archive.cosave_bytes)
            {
                return Err(
                    "mock replay evidence differs from the recorded bridge or initial co-save"
                        .into(),
                );
            }
            Some(meta)
        };
        if archive.cosave_bytes.is_empty() {
            return Err("missing initial mock co-save".into());
        }
        let mut records = parse_flight_records(&archive.bridge_jsonl)
            .map_err(|_| "invalid mock bridge evidence")?;
        let fixture = super::mock_fixture();
        let header = Arc::new(MemoryRecordSink::new());
        let _ = RecordingBridge::new(fixture.clone(), header.clone());
        if records.first() != header.records().first() {
            return Err("missing or incompatible mock replay header".into());
        }
        let requests = Requests::default();
        let mut frames = 0;
        let mut phase = "";
        for (index, record) in records.iter().enumerate() {
            match &record.event {
                BridgeEvent::SessionHeader { .. } if index != 0 => {
                    return Err("duplicate mock replay header".into())
                }
                BridgeEvent::Frame { dt_seconds } => {
                    if !matches!(phase, "on_world_pre_init" | "on_world_ready")
                        || std::time::Duration::try_from_secs_f32(*dt_seconds).is_err()
                    {
                        return Err(format!("invalid mock frame at row {}", index + 1));
                    }
                    frames += 1;
                }
                BridgeEvent::Lifecycle { stage } => {
                    if !matches!(
                        (phase, stage.as_str()),
                        ("", "on_init")
                            | ("on_init", "on_world_pre_init")
                            | ("on_world_pre_init", "on_world_ready")
                            | ("on_world_pre_init" | "on_world_ready", "on_shutdown")
                    ) {
                        return Err(format!("invalid mock lifecycle at row {}", index + 1));
                    }
                    phase = stage;
                }
                _ => requests.observe(record),
            }
            if record.seq != index as u64 + 1 || record.frame != frames {
                return Err(format!(
                    "unexpected mock replay sequence at row {}",
                    index + 1
                ));
            }
        }
        if frames != archive.manifest.frames.last
            || archive.manifest.frames.first != u64::from(frames > 0)
            || phase != "on_shutdown"
        {
            return Err("incomplete mock replay timeline".into());
        }

        // The header predates registration. known_items is a discovery query
        // rather than a recorded gameplay response, so include the registered IDs.
        let content = load_mock_content(mods, &fixture, report);
        if let BridgeEvent::SessionHeader { known_items, .. } = &mut records[0].event {
            *known_items = fixture
                .query_gameplay()
                .expect("mock gameplay")
                .known_item_ids();
        }
        let replay = Arc::new(ReplayBridge::from_records(&records)?);
        let observed = Arc::new(Requests::default());
        let calls = RecordingBridge::new(replay, observed.clone());
        Ok((
            Self {
                fixture,
                calls,
                expected: requests.digest(),
                observed,
                evidence,
            },
            content,
        ))
    }

    pub(super) fn verify(&self, archive: &LoadedRepro, report: &MockReport) -> Result<(), String> {
        let remaining = self.calls.inner().remaining_recorded_calls();
        if remaining != 0 {
            return Err(format!("{remaining} unconsumed gameplay or actuator calls"));
        }
        if self.observed.digest() != self.expected {
            return Err(
                "gameplay or actuator calls diverged (frame, order, actuator owner, arguments or success)"
                    .into(),
            );
        }
        let mut rows = archive.log_jsonl.lines();
        for (index, actual) in report.logs.iter().enumerate() {
            let Some(expected) = rows.next() else {
                return Err(format!("unexpected log row {}", index + 1));
            };
            let row: MockLogLine = serde_json::from_str(expected)
                .map_err(|_| format!("invalid log row {}", index + 1))?;
            if &row != actual {
                return Err(format!(
                    "log row {} differs at frame {}",
                    index + 1,
                    actual.frame
                ));
            }
        }
        if rows.next().is_some() {
            return Err(format!("missing log row {}", report.logs.len() + 1));
        }
        if let Some(meta) = &self.evidence {
            if meta.final_cosave_blake3 != digest(&report.final_cosave_bytes) {
                return Err("final co-save differs".into());
            }
            if meta.events_blake3 != json_digest(&report.event_log) {
                return Err("event log differs".into());
            }
            if meta.supervisor_blake3 != json_digest(&report.supervisor_events) {
                return Err("supervisor decisions differ".into());
            }
        }
        Ok(())
    }
}

impl EngineBridge for MockReplay {
    fn build_info(&self) -> GameBuildInfo {
        self.calls.build_info()
    }
    fn mount_virtual_override(
        &self,
        path: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        self.calls.mount_virtual_override(path, source)
    }
    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        self.calls.unmount_virtual_override(handle)
    }
    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        self.calls.resolve_signature(pattern)
    }
    fn register_callback(
        &self,
        hook: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        self.calls.register_callback(hook, priority, cb)
    }
    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        self.calls.unregister_callback(handle)
    }
    fn capabilities(&self) -> CapabilitySet {
        self.calls.capabilities()
    }
    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        self.calls.query_gameplay()
    }
    fn query_actuators(&self) -> Option<&dyn ActuatorBridge> {
        self.calls.query_actuators()
    }
    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        self.fixture.query_rpg_domain()
    }
    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>> {
        self.fixture.live_actor_ids()
    }
    fn actor_world(&self) -> Option<&dyn ActorWorld> {
        self.fixture.actor_world()
    }
    fn query_records(&self) -> Option<&dyn fablex_bridge_api::WorldRecords> {
        self.fixture.query_records()
    }
    fn query_content(&self) -> Option<&dyn ContentBridge> {
        self.fixture.query_content()
    }
    fn query_persistence(&self) -> Option<&dyn PersistenceBridge> {
        self.fixture.query_persistence()
    }
}
