//! Exhaustive quarantine residue verification (`F-41`).
//!
//! Registers one of every external resource and handle kind a Lua mod can own:
//! 1. `CallbackMultiplexer` (`fablex.hooks.on`)
//! 2. `EventBus` (`fablex.events.on`)
//! 3. `ModScheduler` (`fablex.after`, `fablex.every`, `fablex.task`)
//! 4. `PipelineRegistry` (`fablex.pipeline(...):add / :multiply`)
//! 5. `InteropRegistry` (`fablex.interop.provide`)
//! 6. `LeaseService` + `LeaseEffects` (`actor_control`, `ai_pause`)
//! 7. `OverlayUiRegistry` windows (`fablex.ui.create_window`)
//! 8. `GameplayArbiter` (`fablex.player.set_damage_multiplier`, `set_god_mode`)
//! 9. `Addressing` scripted hooks (`fablex.addr.hook`)
//! 10. RPG domain hooks: `UiMenu`, `Economy`, `NpcSocial`, `Combat`, `World` (quest + demon door),
//!     and `WorldAudio` (`mount_audio_override`)
//! 11. `CoSaveStore` data (`fablex.cosave.set`) — MUST be preserved across quarantine (Rule 3)
//!
//! Then quarantines the mod (both directly and through the fault supervisor) and asserts
//! that every single registry holds zero entries for the quarantined mod, a bystander mod's
//! registrations remain untouched, and the quarantined mod's co-save data survives intact.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_addrlib::{Addressing, HookError, ScriptedHookFn};
use fablex_bridge_api::gameplay::GameplayBridge;
use fablex_bridge_api::{
    EngineBridge, HookContext, HookPoint, LeaseEffects, MockEngineBridge, MockLeaseEffects,
    OverlayUiRegistry, PersistentActorId, CAPABILITY_LEASE_AI_PAUSE,
    CAPABILITY_LEASE_EQUIPMENT_HIDE,
};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{
    FrameSettings, ModVmStatus, ScriptHost, ScriptHostOptions, SupervisorPolicy, SupervisorState,
};
use serde_json::json;

#[derive(Default)]
struct FakeAddressing {
    hooks: Mutex<BTreeMap<u64, (String, ScriptedHookFn)>>,
}

impl FakeAddressing {
    fn hook_count(&self) -> usize {
        self.hooks.lock().unwrap().len()
    }

    fn hook_count_for(&self, mod_id: &str) -> usize {
        self.hooks
            .lock()
            .unwrap()
            .values()
            .filter(|(owner, _)| owner == mod_id)
            .count()
    }
}

impl Addressing for FakeAddressing {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        match id {
            "player.get_health" => Ok(0x1_4000_1000),
            "player.apply_damage" => Ok(0x1_4000_2000),
            other => Err(format!("FX-E302: '{other}' not found")),
        }
    }

    fn build_info(&self) -> serde_json::Value {
        json!({ "steam_build_id": 42, "table_version": 3, "known_build": true })
    }

    fn prototype(&self, _id: &str) -> Option<fablex_addrlib::FunctionPrototype> {
        Some(fablex_addrlib::FunctionPrototype::four_ints())
    }

    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!()
    }

    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        _load_order_index: usize,
        _prototype: fablex_addrlib::FunctionPrototype,
        cb: ScriptedHookFn,
    ) -> Result<fablex_addrlib::ScriptHookInstall, HookError> {
        let mut hooks = self.hooks.lock().unwrap();
        if let Some((owner, _)) = hooks.get(&target) {
            return Err(HookError::Conflict {
                target,
                owner: owner.clone(),
            });
        }
        hooks.insert(target, (mod_id.to_owned(), cb));
        Ok(fablex_addrlib::ScriptHookInstall {
            handle: target,
            existing_owners: Vec::new(),
        })
    }

    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        let mut hooks = self.hooks.lock().unwrap();
        match hooks.get(&handle) {
            Some((owner, _)) if owner == mod_id => {
                hooks.remove(&handle);
                Ok(())
            }
            _ => Err(HookError::UnknownHandle(handle)),
        }
    }

    fn unhook_all(&self, mod_id: &str, _side: fablex_bridge_api::ModSide) {
        self.hooks
            .lock()
            .unwrap()
            .retain(|_, (owner, _)| owner != mod_id);
    }
}

fn script_mod(
    dir: &std::path::Path,
    mod_id: &str,
    requires_ids: &[&str],
    provides: serde_json::Value,
    lua: &str,
) -> ResolvedMod {
    let mod_dir = dir.join(mod_id);
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    std::fs::write(mod_dir.join("scripts/main.lua"), lua).unwrap();
    let manifest = json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        "requires_ids": requires_ids,
        "provides": provides,
    });
    let manifest = ModManifest::from_json_value(manifest, Some(mod_id), None).unwrap();
    ResolvedMod {
        mod_id: mod_id.to_owned(),
        priority: 0,
        manifest,
        mod_dir: Some(mod_dir),
        real_path: None,
        source_mod_name: None,
    }
}

struct Harness {
    bridge: Arc<MockEngineBridge>,
    overlay: Arc<OverlayUiRegistry>,
    addressing: Arc<FakeAddressing>,
    lease_fx: Arc<MockLeaseEffects>,
    host: ScriptHost,
}

impl Harness {
    fn new() -> Self {
        let bridge = MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_gameplay()
            .with_mock_content()
            .with_cosave_isolation();
        let mut caps = bridge.capabilities();
        caps.insert(CAPABILITY_LEASE_AI_PAUSE);
        caps.insert(CAPABILITY_LEASE_EQUIPMENT_HIDE);
        bridge.set_capabilities(caps);
        let bridge = Arc::new(bridge);

        let host = ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            ..Default::default()
        });
        host.set_frame_settings(FrameSettings {
            budget: Duration::from_secs(10),
            slow_mod: Duration::from_secs(10),
            throttle_slow_mods: false,
        });

        let overlay = Arc::new(OverlayUiRegistry::default());
        host.set_overlay_ui(Some(Arc::clone(&overlay)));

        let addressing = Arc::new(FakeAddressing::default());
        host.set_addressing(Some(Arc::clone(&addressing) as Arc<dyn Addressing>));

        let lease_fx = Arc::new(MockLeaseEffects::new());
        host.leases()
            .set_effects(Some(Arc::clone(&lease_fx) as Arc<dyn LeaseEffects>));

        Self {
            bridge,
            overlay,
            addressing,
            lease_fx,
            host,
        }
    }
}

const DIRTY_MOD_LUA: &str = r#"
    -- 1. CallbackMultiplexer
    fablex.hooks.on("tick", function() end)
    -- 2. EventBus
    fablex.events.on("custom.ping", function() end)
    -- 3. ModScheduler (one-shot timer, repeating timer, coroutine task)
    fablex.after(30.0, function() end)
    fablex.every(15.0, function() end)
    fablex.task(function()
        while true do
            fablex.yield(10.0)
        end
    end)
    -- 4. PipelineRegistry
    local pipe = fablex.pipeline("economy.price")
    pipe:add(function() return 25 end)
    pipe:multiply(function() return 2 end)
    -- 5. InteropRegistry
    fablex.interop.provide("svc", "1.0.0", {
        ping = function() return "pong" end,
    })
    -- 6. LeaseService + LeaseEffects
    assert(fablex.leases.acquire{ kind = "actor_control", actor = "42", tag = "dirty" })
    assert(fablex.leases.acquire{ kind = "ai_pause", actor = "42", tag = "freeze" })
    -- 7. OverlayUiRegistry window
    local win = fablex.ui.create_window{ id = "panel", title = "Dirty Window", hotkey = "F8" }
    win:set_widgets{ { type = "label", id = "lbl", text = "hi" } }
    -- 8. GameplayArbiter
    fablex.player.set_damage_multiplier(4.0)
    fablex.player.set_god_mode(true)
    -- 9. Addressing hook
    fablex.addr.hook("player.get_health", function(args, original) return original() end)
    -- 10. All six RPG domain callback/override kinds
    fablex.domains.ui.on_menu_event(function() end)
    fablex.domains.economy.on_price_calc(function() end)
    fablex.domains.npc_social.on_relationship_change(function() end)
    fablex.domains.combat.on_damage(function() end)
    fablex.domains.world.on_quest_stage(function() end)
    fablex.domains.world.on_demon_door(function() end)
    fablex.domains.world.mount_audio_override("audio/ui/click.wem", "mods/dirty_mod/click.wem")
    -- 11. Co-save data (MUST survive quarantine per Rule 3)
    fablex.cosave.set("kept", "safe")
"#;

const CLEAN_MOD_LUA: &str = r#"
    fablex.hooks.on("tick", function() end)
    fablex.events.on("custom.ping", function() end)
    fablex.after(30.0, function() end)
    fablex.pipeline("economy.price"):add(function() return 10 end)
    fablex.interop.provide("clean_svc", "1.0.0", { ok = function() return true end })
    assert(fablex.leases.acquire{ kind = "actor_control", actor = "99", tag = "clean" })
    fablex.ui.create_window{ id = "clean_panel", title = "Clean Window", hotkey = "F9" }
    fablex.player.set_damage_multiplier(2.0)
    fablex.addr.hook("player.apply_damage", function(args, original) return original() end)
    fablex.domains.ui.on_menu_event(function() end)
    fablex.domains.economy.on_price_calc(function() end)
    fablex.domains.npc_social.on_relationship_change(function() end)
    fablex.domains.combat.on_damage(function() end)
    fablex.domains.world.on_quest_stage(function() end)
    fablex.domains.world.mount_audio_override("audio/ui/open.wem", "mods/clean_mod/open.wem")
    fablex.cosave.set("clean_key", "intact")
"#;

fn assert_loaded_before_quarantine(h: &Harness) {
    assert_eq!(h.host.multiplexer().count_for(&HookPoint::Tick), 2);
    assert_eq!(h.host.event_bus().subscriber_count("custom.ping"), 2);
    assert_eq!(h.host.pipelines().count_for_mod("dirty_mod"), 2);
    assert_eq!(h.host.pipelines().count_for_mod("clean_mod"), 1);
    assert_eq!(h.host.interop().list().len(), 2);
    assert_eq!(h.host.leases().all().len(), 3);
    assert!(h.lease_fx.is_ai_paused(PersistentActorId(42)));
    assert_eq!(h.overlay.registered_windows().len(), 2);
    let gameplay = h.bridge.mock_gameplay().unwrap();
    // 4.0 (dirty) * 2.0 (clean) = 8.0
    assert!((gameplay.damage_multiplier().unwrap() - 8.0).abs() < 1e-6);
    assert!(gameplay.god_mode().unwrap());
    assert_eq!(h.addressing.hook_count(), 2);
    assert_eq!(h.bridge.mock_ui().menu_listener_count(), 2);
    assert_eq!(h.bridge.mock_economy().hook_count(), 2);
    assert_eq!(h.bridge.mock_npc_social().hook_count(), 2);
    assert_eq!(h.bridge.mock_combat().hook_count(), 2);
    assert_eq!(h.bridge.mock_world().hook_count(), 3); // 2 dirty + 1 clean
    assert_eq!(h.bridge.mock_world().audio_overrides_snapshot().len(), 2);

    // Run one frame so `frame_stats()` tracks both mods and the task starts & yields.
    h.host.run_frame(1.0 / 60.0);
    let stats = h.host.frame_stats();
    let dirty_stats = stats.iter().find(|s| s.mod_id == "dirty_mod").unwrap();
    assert_eq!(dirty_stats.timers, 2);
    assert_eq!(dirty_stats.tasks, 1);
    let clean_stats = stats.iter().find(|s| s.mod_id == "clean_mod").unwrap();
    assert_eq!(clean_stats.timers, 1);
}

fn assert_zero_residue_for_dirty_and_clean_untouched(h: &Harness) {
    assert_eq!(
        h.host.mod_status("dirty_mod"),
        Some(ModVmStatus::Quarantined)
    );
    assert_eq!(h.host.mod_status("clean_mod"), Some(ModVmStatus::Active));

    // 1. CallbackMultiplexer: only clean_mod remains.
    let tick_entries = h.host.multiplexer().entries_for(&HookPoint::Tick);
    assert_eq!(tick_entries.len(), 1);
    assert_eq!(tick_entries[0].0, "clean_mod");

    // 2. EventBus: only clean_mod remains.
    assert_eq!(h.host.event_bus().subscriber_count("custom.ping"), 1);

    // 3. ModScheduler: dirty_mod has 0 timers and 0 tasks; clean_mod keeps its 1 timer.
    let stats = h.host.frame_stats();
    let dirty_stats = stats.iter().find(|s| s.mod_id == "dirty_mod").unwrap();
    assert_eq!(
        dirty_stats.timers, 0,
        "dirty_mod timers leaked after quarantine"
    );
    assert_eq!(
        dirty_stats.tasks, 0,
        "dirty_mod tasks leaked after quarantine"
    );
    let clean_stats = stats.iter().find(|s| s.mod_id == "clean_mod").unwrap();
    assert_eq!(clean_stats.timers, 1);

    // 4. PipelineRegistry: dirty_mod detached; economy.price evaluates only clean_mod (+10).
    assert_eq!(h.host.pipelines().count_for_mod("dirty_mod"), 0);
    assert_eq!(h.host.pipelines().count_for_mod("clean_mod"), 1);
    let outcome = h
        .host
        .evaluate_pipeline("economy.price", 100.0, &HookContext::tick(1.0 / 60.0));
    assert!(
        (outcome.value - 110.0).abs() < 1e-9,
        "got {}",
        outcome.value
    );

    // 5. InteropRegistry: dirty_mod's interface removed; clean_mod's remains.
    let interfaces = h.host.interop().list();
    assert_eq!(interfaces.len(), 1);
    assert_eq!(interfaces[0].mod_id, "clean_mod");

    // 6. LeaseService + LeaseEffects: dirty_mod leases & ai_pause effect reverted; clean_mod kept.
    let leases = h.host.leases().all();
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].holder, "clean_mod");
    assert!(!h.lease_fx.is_ai_paused(PersistentActorId(42)));

    // 7. OverlayUiRegistry windows: dirty_mod window detached; clean_mod window remains.
    let windows = h.overlay.registered_windows();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].0, "clean_mod");

    // 8. GameplayArbiter: dirty_mod's 4x and god_mode dropped; clean_mod's 2x remains.
    let gameplay = h.bridge.mock_gameplay().unwrap();
    assert!(
        (gameplay.damage_multiplier().unwrap() - 2.0).abs() < 1e-6,
        "got {}",
        gameplay.damage_multiplier().unwrap()
    );
    assert!(!gameplay.god_mode().unwrap());

    // 9. Addressing hooks: dirty_mod unhooked; clean_mod hook remains.
    assert_eq!(h.addressing.hook_count_for("dirty_mod"), 0);
    assert_eq!(h.addressing.hook_count_for("clean_mod"), 1);

    // 10. RPG domain hooks & audio overrides: every dirty_mod handle detached; clean_mod kept.
    assert_eq!(h.bridge.mock_ui().menu_listener_count(), 1);
    assert_eq!(h.bridge.mock_economy().hook_count(), 1);
    assert_eq!(h.bridge.mock_npc_social().hook_count(), 1);
    assert_eq!(h.bridge.mock_combat().hook_count(), 1);
    assert_eq!(h.bridge.mock_world().hook_count(), 1);
    let audio = h.bridge.mock_world().audio_overrides_snapshot();
    assert_eq!(audio.len(), 1);
    let (_, override_vpath) = audio.values().next().unwrap();
    assert_eq!(override_vpath.as_str(), "mods/clean_mod/open.wem");

    // 11. CoSaveStore: Rule 3 — quarantined mod's saved data is preserved intact.
    let cosave = h.host.cosave().lock().unwrap();
    assert_eq!(
        cosave
            .scoped("dirty_mod")
            .unwrap()
            .get_json::<serde_json::Value>("kept")
            .unwrap(),
        Some(json!("safe"))
    );
    assert_eq!(
        cosave
            .scoped("clean_mod")
            .unwrap()
            .get_json::<serde_json::Value>("clean_key")
            .unwrap(),
        Some(json!("intact"))
    );
}

#[test]
fn direct_quarantine_leaves_zero_residue_across_every_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let dirty = script_mod(
        tmp.path(),
        "dirty_mod",
        &["player.get_health"],
        json!({ "svc": "1.0.0" }),
        DIRTY_MOD_LUA,
    );
    let clean = script_mod(
        tmp.path(),
        "clean_mod",
        &["player.apply_damage"],
        json!({ "clean_svc": "1.0.0" }),
        CLEAN_MOD_LUA,
    );
    h.host.load_resolved_mods(&[dirty, clean], None);
    assert_loaded_before_quarantine(&h);

    // Trigger immediate quarantine of dirty_mod via exec_in_mod fault.
    let err = h
        .host
        .exec_in_mod("dirty_mod", "fatal.lua", "error('fatal crash')")
        .expect_err("fatal error must quarantine dirty_mod");
    assert_eq!(err.code.as_str(), "FX-E401");

    assert_zero_residue_for_dirty_and_clean_untouched(&h);
}

#[test]
fn supervisor_escalated_quarantine_leaves_zero_residue_across_every_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.host.set_supervisor_policy(SupervisorPolicy {
        strikes_to_suspend: 2,
        window_frames: 60,
        suspend_frames: 2,
        max_suspensions: 1,
        forgive_frames: 600,
    });

    let dirty_with_fault = format!(
        "{DIRTY_MOD_LUA}\n\
         fablex.events.on('trigger.boom', function() error('repeated callback boom') end)\n"
    );
    let dirty = script_mod(
        tmp.path(),
        "dirty_mod",
        &["player.get_health"],
        json!({ "svc": "1.0.0" }),
        &dirty_with_fault,
    );
    let clean = script_mod(
        tmp.path(),
        "clean_mod",
        &["player.apply_damage"],
        json!({ "clean_svc": "1.0.0" }),
        CLEAN_MOD_LUA,
    );
    h.host.load_resolved_mods(&[dirty, clean], None);
    assert_loaded_before_quarantine(&h);

    // Strike 1 + Strike 2 -> Suspended (hot quarantine: leases released, hooks still attached).
    let _ = h.host.event_bus().emit("trigger.boom", &json!({}));
    assert_eq!(
        h.host.supervisor_state("dirty_mod"),
        SupervisorState::Running
    );
    let _ = h.host.event_bus().emit("trigger.boom", &json!({}));
    assert!(matches!(
        h.host.supervisor_state("dirty_mod"),
        SupervisorState::Suspended { .. }
    ));

    // Advance past suspension window so dirty_mod resumes.
    h.host.run_frame(1.0 / 60.0);
    h.host.run_frame(1.0 / 60.0);
    h.host.run_frame(1.0 / 60.0);
    assert_eq!(
        h.host.supervisor_state("dirty_mod"),
        SupervisorState::Running
    );

    // Second strike storm exceeds max_suspensions = 1 -> full Quarantine!
    let _ = h.host.event_bus().emit("trigger.boom", &json!({}));
    let _ = h.host.event_bus().emit("trigger.boom", &json!({}));
    assert_eq!(
        h.host.supervisor_state("dirty_mod"),
        SupervisorState::Quarantined
    );
    assert_eq!(h.host.event_bus().subscriber_count("trigger.boom"), 0);

    assert_zero_residue_for_dirty_and_clean_untouched(&h);
}
