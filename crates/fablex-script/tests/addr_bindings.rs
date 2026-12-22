//! `fablex.addr` Lua bindings against an in-memory address/hook provider (`#269`, `#270`, `#271`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_addrlib::{
    check_call_args, Addressing, FunctionPrototype, HookArgValue, HookError, NestedCall, ParamType,
    ReturnType, ScriptHookInstall, ScriptedHookFn, MAX_NESTED_CALLS,
};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{FrameEvent, FrameSettings, ScriptHost};
use serde_json::json;

#[derive(Clone)]
struct HookEntry {
    handle: u64,
    mod_id: String,
    load_order_index: usize,
    cb: ScriptedHookFn,
}

#[derive(Default)]
struct FakeAddressing {
    next_handle: Mutex<u64>,
    hooks: Mutex<BTreeMap<u64, Vec<HookEntry>>>,
    reserved_seams: Mutex<BTreeMap<u64, String>>,
}

impl FakeAddressing {
    fn call(
        &self,
        target: u64,
        args: &[HookArgValue],
        original: &dyn Fn(&[HookArgValue]) -> HookArgValue,
    ) -> HookArgValue {
        let chain: Vec<ScriptedHookFn> = self
            .hooks
            .lock()
            .unwrap()
            .get(&target)
            .map(|list| list.iter().map(|e| Arc::clone(&e.cb)).collect())
            .unwrap_or_default();
        fn run_chain(
            chain: &[ScriptedHookFn],
            args: &[HookArgValue],
            original: &dyn Fn(&[HookArgValue]) -> HookArgValue,
        ) -> HookArgValue {
            match chain.split_first() {
                None => original(args),
                Some((first, rest)) => {
                    first(args, &|next_args| run_chain(rest, next_args, original))
                }
            }
        }
        run_chain(&chain, args, original)
    }

    fn call_i64(&self, target: u64, args: [i64; 4], original: &dyn Fn([i64; 4]) -> i64) -> i64 {
        let typed = [
            HookArgValue::Ptr(args[0] as u64),
            HookArgValue::Int(args[1]),
            HookArgValue::Int(args[2]),
            HookArgValue::Int(args[3]),
        ];
        let ret = self.call(target, &typed, &|a| {
            let raw = [
                a.first().map_or(0, |v| v.as_raw_u64() as i64),
                a.get(1).map_or(0, |v| v.as_raw_u64() as i64),
                a.get(2).map_or(0, |v| v.as_raw_u64() as i64),
                a.get(3).map_or(0, |v| v.as_raw_u64() as i64),
            ];
            HookArgValue::Int(original(raw))
        });
        match ret {
            HookArgValue::Int(v) => v,
            other => other.as_raw_u64() as i64,
        }
    }

    fn hook_count(&self) -> usize {
        self.hooks.lock().unwrap().values().map(Vec::len).sum()
    }
}

impl Addressing for FakeAddressing {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        match id {
            "player.get_health" => Ok(0x1_4000_1000),
            "player.apply_damage" => Ok(0x1_4000_2000),
            "player.apply_float_damage" => Ok(0x1_4000_3000),
            "player.no_proto" => Ok(0x1_4000_4000),
            "player.too_many_args" => Ok(0x1_4000_5000),
            other => Err(format!("FX-E302: '{other}' not found")),
        }
    }

    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        match id {
            "player.get_health" | "player.apply_damage" => Some(FunctionPrototype::new(
                vec![
                    ParamType::Ptr,
                    ParamType::Int,
                    ParamType::Int,
                    ParamType::Int,
                ],
                ReturnType::Int,
            )),
            "player.apply_float_damage" => Some(FunctionPrototype::new(
                vec![ParamType::Ptr, ParamType::F32],
                ReturnType::F64,
            )),
            "player.too_many_args" => Some(FunctionPrototype::new(
                vec![ParamType::Int; 9],
                ReturnType::Int,
            )),
            "player.no_proto" => None,
            _ => None,
        }
    }

    fn build_info(&self) -> serde_json::Value {
        json!({ "steam_build_id": 42, "table_version": 3, "known_build": true })
    }

    /// Runs the hooks on the function, as the real call does.
    fn call_function(
        &self,
        caller: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        check_call_args(id, &self.prototype(id).unwrap(), args)?;
        if id == "player.get_health" && args[1] == HookArgValue::Int(-1) {
            return Err(format!("{caller} was refused"));
        }
        let _nested = NestedCall::enter(id)?;
        Ok(self.call(self.resolve_id(id)?, args, &|a| match a {
            [_, HookArgValue::F32(v)] => HookArgValue::F64(f64::from(*v) * 2.0),
            [_, HookArgValue::Int(a), HookArgValue::Int(b), HookArgValue::Int(c)] => {
                HookArgValue::Int(a + b * 10 + c * 100)
            }
            other => panic!("unexpected {other:?}"),
        }))
    }

    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!()
    }

    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        load_order_index: usize,
        _proto: FunctionPrototype,
        cb: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        let mut next = self.next_handle.lock().unwrap();
        *next += 1;
        let handle = *next;
        let mut hooks = self.hooks.lock().unwrap();
        let chain = hooks.entry(target).or_default();
        let existing_owners: Vec<String> = chain.iter().map(|e| e.mod_id.clone()).collect();
        chain.push(HookEntry {
            handle,
            mod_id: mod_id.to_owned(),
            load_order_index,
            cb,
        });
        chain.sort_by_key(|e| (e.load_order_index, e.handle));
        Ok(ScriptHookInstall {
            handle,
            existing_owners,
        })
    }

    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        let mut hooks = self.hooks.lock().unwrap();
        let mut found = false;
        hooks.retain(|_, chain| {
            let before = chain.len();
            chain.retain(|e| !(e.handle == handle && e.mod_id == mod_id));
            if chain.len() != before {
                found = true;
            }
            !chain.is_empty()
        });
        if found {
            Ok(())
        } else {
            Err(HookError::UnknownHandle(handle))
        }
    }

    fn unhook_all(&self, mod_id: &str) {
        let mut hooks = self.hooks.lock().unwrap();
        hooks.retain(|_, chain| {
            chain.retain(|e| e.mod_id != mod_id);
            !chain.is_empty()
        });
    }

    fn reserve_seam_target(&self, target: u64, seam: &str) {
        self.reserved_seams
            .lock()
            .unwrap()
            .insert(target, seam.to_owned());
    }

    fn reserved_seam(&self, target: u64) -> Option<String> {
        self.reserved_seams.lock().unwrap().get(&target).cloned()
    }
}

fn script_mod(dir: &std::path::Path, mod_id: &str, requires: &[&str], lua: &str) -> ResolvedMod {
    let mod_dir = dir.join(mod_id);
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    std::fs::write(mod_dir.join("scripts/main.lua"), lua).unwrap();
    let manifest = json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        "requires_ids": requires,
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

#[test]
fn lua_hooks_resolve_chain_in_load_order_and_warn_on_overlap() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let mod_a = script_mod(
        tmp.path(),
        "mod_a",
        &["player.get_health", "player.apply_damage"],
        r#"
            local addr, err = fablex.addr.resolve_id("player.get_health")
            resolved = addr
            info = fablex.addr.build_info()
            calls = 0
            -- Health getter: always report at least 999.
            health_hook = fablex.addr.hook("player.get_health", function(args, original)
                calls = calls + 1
                local real = original()
                if real < 999 then return 999 end
                return real
            end)
            -- Damage: halve the amount (2nd argument) and let the next mod / game apply it.
            fablex.addr.hook("player.apply_damage", function(args, original)
                return original(nil, args[2] // 2)
            end)
            ok_undeclared = pcall(fablex.addr.resolve_id, "world.spawn_item")
        "#,
    );
    let mod_b = script_mod(
        tmp.path(),
        "mod_b",
        &["player.apply_damage"],
        r#"
            -- Chained after mod_a: subtract 5 from the already-halved damage.
            b_hook = fablex.addr.hook("player.apply_damage", function(args, original)
                seen_by_b = args[2]
                return original(nil, args[2] - 5)
            end)
        "#,
    );
    host.load_resolved_mods(&[mod_a, mod_b], None);

    assert_eq!(
        host.eval_json_in_mod("mod_a", "c", "return resolved")
            .unwrap(),
        json!(0x1_4000_1000u64)
    );
    assert_eq!(
        host.eval_json_in_mod("mod_a", "c", "return info.table_version")
            .unwrap(),
        json!(3)
    );
    assert_eq!(
        host.eval_json_in_mod("mod_a", "c", "return ok_undeclared")
            .unwrap(),
        json!(false)
    );

    // Overlap warning logged once naming both mods (#270).
    let (logs, _) = host.logs_since(0);
    assert!(
        logs.iter().any(|e| {
            e.level == "warn"
                && e.message.contains("player.apply_damage")
                && e.message.contains("mod_a")
                && e.message.contains("mod_b")
        }),
        "expected overlap warning in logs: {logs:?}"
    );

    // Simulate the game calling hooked functions.
    assert_eq!(
        fake.call_i64(0x1_4000_1000, [0x5000, 0, 0, 0], &|_| 120),
        999
    );
    assert_eq!(
        fake.call_i64(0x1_4000_1000, [0x5000, 0, 0, 0], &|_| 1500),
        1500
    );

    // Chained damage: 80 -> mod_a halves to 40 -> mod_b subtracts 5 -> game sees 35.
    let seen = Mutex::new(Vec::new());
    let ret = fake.call_i64(0x1_4000_2000, [0x5000, 80, 0, 0], &|a| {
        seen.lock().unwrap().push(a);
        7
    });
    assert_eq!(ret, 7);
    assert_eq!(
        host.eval_json_in_mod("mod_b", "c", "return seen_by_b")
            .unwrap(),
        json!(40)
    );
    assert_eq!(seen.lock().unwrap().as_slice(), &[[0x5000, 35, 0, 0]]);

    // Unloading mod_a leaves mod_b's hook working on player.apply_damage!
    host.unload_mod("mod_a");
    seen.lock().unwrap().clear();
    let ret2 = fake.call_i64(0x1_4000_2000, [0x5000, 80, 0, 0], &|a| {
        seen.lock().unwrap().push(a);
        9
    });
    assert_eq!(ret2, 9);
    assert_eq!(seen.lock().unwrap().as_slice(), &[[0x5000, 75, 0, 0]]);

    host.unload_mod("mod_b");
    assert_eq!(fake.hook_count(), 0);
}

#[test]
fn lua_hook_enforces_prototype_and_carries_float_args_and_returns() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let m = script_mod(
        tmp.path(),
        "proto_mod",
        &[
            "player.no_proto",
            "player.too_many_args",
            "player.apply_float_damage",
        ],
        r#"
            ok_no_proto, err_no_proto = pcall(fablex.addr.hook, "player.no_proto", function(a, o) return o() end)
            ok_too_many, err_too_many = pcall(fablex.addr.hook, "player.too_many_args", function(a, o) return o() end)
            fablex.addr.hook("player.apply_float_damage", function(args, original)
                local res = original(args[1], args[2] * 0.5)
                return res + 0.25
            end)
        "#,
    );
    host.load_resolved_mods(&[m], None);

    assert_eq!(
        host.eval_json_in_mod("proto_mod", "c", "return ok_no_proto")
            .unwrap(),
        json!(false)
    );
    let err_np = host
        .eval_json_in_mod("proto_mod", "c", "return tostring(err_no_proto)")
        .unwrap();
    assert!(
        err_np.as_str().unwrap().contains("prototype")
            && err_np.as_str().unwrap().contains("native"),
        "{err_np}"
    );
    assert_eq!(
        host.eval_json_in_mod("proto_mod", "c", "return ok_too_many")
            .unwrap(),
        json!(false)
    );
    let err_tm = host
        .eval_json_in_mod("proto_mod", "c", "return tostring(err_too_many)")
        .unwrap();
    assert!(
        err_tm.as_str().unwrap().contains("9 arguments")
            && err_tm.as_str().unwrap().contains("native"),
        "{err_tm}"
    );

    let out = fake.call(
        0x1_4000_3000,
        &[HookArgValue::Ptr(0xABCD), HookArgValue::F32(12.5)],
        &|args| {
            assert_eq!(args[0], HookArgValue::Ptr(0xABCD));
            let HookArgValue::F32(dmg) = args[1] else {
                panic!("expected f32 arg, got {:?}", args[1]);
            };
            assert!((dmg - 6.25).abs() < 1e-5, "got {dmg}");
            HookArgValue::F64(f64::from(dmg) * 2.0)
        },
    );
    let HookArgValue::F64(res) = out else {
        panic!("expected f64 return, got {out:?}");
    };
    assert!((res - 12.75).abs() < 1e-6, "got {res}");
}

#[test]
fn hot_lua_hook_outside_frame_mode_counts_toward_frame_cost_and_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    // Low threshold so CI runners trigger deterministically in milliseconds.
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_millis(50),
        slow_mod: Duration::from_micros(100),
        throttle_slow_mods: false,
    });
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let m = script_mod(
        tmp.path(),
        "hot_hook_mod",
        &["player.get_health"],
        r#"
            fablex.addr.hook("player.get_health", function(args, original)
                local s = 0
                for i = 1, 50 do s = s + i end
                return original()
            end)
        "#,
    );
    host.load_resolved_mods(&[m], None);

    // Run enough frames past SLOW_RUNS_BEFORE_ACTION (120) with hot hook traffic OUTSIDE run_frame.
    let mut saw_slow_event = false;
    for frame in 0..140 {
        let calls = if frame == 0 { 10_000 } else { 80 };
        for _ in 0..calls {
            let _ = fake.call_i64(0x1_4000_1000, [0; 4], &|_| 100);
        }
        let report = host.run_frame(0.016);
        if report
            .events
            .iter()
            .any(|e| matches!(e, FrameEvent::SlowMod { mod_id, .. } if mod_id == "hot_hook_mod"))
        {
            saw_slow_event = true;
            break;
        }
    }
    let stats = host.frame_stats();
    let st = stats
        .iter()
        .find(|s| s.mod_id == "hot_hook_mod")
        .expect("hot_hook_mod stats present");
    assert!(st.hook_calls >= 10_000, "hook_calls={}", st.hook_calls);
    assert!(
        st.hook_time > Duration::ZERO,
        "hook_time={:?}",
        st.hook_time
    );
    assert!(st.avg_ms > 0.0, "avg_ms={}", st.avg_ms);
    assert!(saw_slow_event, "expected SlowMod warning for hot Lua hook");
}

#[test]
fn address_hook_cost_is_charged_once_and_does_not_follow_a_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let m = script_mod(
        tmp.path(),
        "probe",
        &["player.get_health"],
        r#"fablex.addr.hook("player.get_health", function() return 7 end)"#,
    );
    host.load_resolved_mods(&[m], None);
    let fire = || fake.call_i64(0x1_4000_1000, [0; 4], &|_| 5);
    assert_eq!(fire(), 7);
    host.run_frame(0.016);
    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "probe").unwrap();
    assert_eq!(st.hook_calls, 1);
    assert_eq!(st.last, st.hook_time);
    assert_eq!((st.tick_calls, st.shared_tick_calls), (0, 0));
    host.run_frame(0.016);
    let next = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "probe")
        .unwrap();
    assert_eq!((next.hook_calls, next.runs), (1, st.runs));

    assert_eq!(fire(), 7);
    host.reload_mod("probe").unwrap();
    host.set_save_disabled_mods(["probe".to_owned()].into());
    assert_eq!(fire(), 5);
    host.run_frame(0.016);
    assert!(host
        .frame_stats()
        .iter()
        .all(|s| s.hook_calls == 0 && s.hook_time.is_zero()));
    host.set_save_disabled_mods(Default::default());
    assert_eq!(fire(), 7);
    host.run_frame(0.016);
    let fresh = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "probe")
        .unwrap();
    assert_eq!(fresh.hook_calls, 1);
}

#[test]
fn off_frame_thread_lua_hook_passes_straight_through_without_deadlock() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let m = script_mod(
        tmp.path(),
        "thread_mod",
        &["player.get_health"],
        r#"
            lua_hits = 0
            fablex.addr.hook("player.get_health", function(args, original)
                lua_hits = lua_hits + 1
                return original() + 1000
            end)
        "#,
    );
    host.load_resolved_mods(&[m], None);

    // Pin the frame thread to this test thread.
    host.run_frame(0.016);
    assert_eq!(fake.call_i64(0x1_4000_1000, [0; 4], &|_| 5), 1005);

    // Calling from a worker thread must pass straight through to original (5, not 1005).
    let fake_bg = Arc::clone(&fake);
    let worker_ret = std::thread::spawn(move || fake_bg.call_i64(0x1_4000_1000, [0; 4], &|_| 5))
        .join()
        .expect("worker thread joined cleanly");
    assert_eq!(worker_ret, 5);
    assert_eq!(
        host.eval_json_in_mod("thread_mod", "c", "return lua_hits")
            .unwrap(),
        json!(1)
    );
    let (logs, _) = host.logs_since(0);
    assert!(
        logs.iter()
            .any(|l| l.message.contains("off the frame thread")),
        "expected off-frame warning log: {logs:?}"
    );
}

#[test]
fn erroring_hook_supervises_then_quarantines_mod_and_calls_original() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_supervisor_policy(fablex_script::SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 3,
        suspend_frames: 2,
        max_suspensions: 1,
        forgive_frames: 36_000,
    });
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let m = script_mod(
        tmp.path(),
        "buggy",
        &["player.get_health"],
        r#"fablex.addr.hook("player.get_health", function() error("oops") end)"#,
    );
    host.load_resolved_mods(&[m], None);
    // Single error falls back to original without killing the mod.
    assert_eq!(fake.call_i64(0x1_4000_1000, [0; 4], &|_| 55), 55);
    assert_eq!(
        host.mod_status("buggy"),
        Some(fablex_script::ModVmStatus::Active)
    );
    // Two more strikes suspend the mod (hook stays registered, calls fall through to original).
    assert_eq!(fake.call_i64(0x1_4000_1000, [0; 4], &|_| 55), 55);
    assert_eq!(fake.call_i64(0x1_4000_1000, [0; 4], &|_| 55), 55);
    assert_eq!(
        host.mod_status("buggy"),
        Some(fablex_script::ModVmStatus::Suspended)
    );
    // Advance frames so the suspension expires, then trigger the next fault burst -> quarantine.
    host.run_frame(0.016);
    host.run_frame(0.016);
    assert_eq!(
        host.mod_status("buggy"),
        Some(fablex_script::ModVmStatus::Active)
    );
    for _ in 0..3 {
        assert_eq!(fake.call_i64(0x1_4000_1000, [0; 4], &|_| 55), 55);
    }
    assert!(host.is_quarantined("buggy"));
    assert_eq!(fake.hook_count(), 0, "quarantine detaches hooks");
}

#[test]
fn lua_hook_refuses_seam_reserved_target_and_names_the_seam() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    fake.reserve_seam_target(0x1_4000_2000, "combat.damage");
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let m = script_mod(
        tmp.path(),
        "raw_detour_mod",
        &["player.apply_damage"],
        r#"
            ok, err = pcall(fablex.addr.hook, "player.apply_damage", function(args, orig)
                return orig()
            end)
            msg = tostring(err)
        "#,
    );
    host.load_resolved_mods(&[m], None);
    assert_eq!(
        host.eval_json_in_mod("raw_detour_mod", "c", "return ok")
            .unwrap(),
        json!(false)
    );
    let msg = host
        .eval_json_in_mod("raw_detour_mod", "c", "return msg")
        .unwrap();
    let msg = msg.as_str().unwrap();
    assert!(msg.contains("combat.damage"), "{msg}");
    assert!(msg.contains("fablex.pipeline"), "{msg}");
    assert_eq!(fake.hook_count(), 0);
}

#[test]
fn retired_owner_address_hook_cannot_charge_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let m = script_mod(
        tmp.path(),
        "probe",
        &["player.get_health"],
        r#"fablex.addr.hook("player.get_health", function()
            fablex.events.emit("replace", {})
            return 7
        end)"#,
    );
    host.load_resolved_mods(&[m], None);
    let weak = Arc::downgrade(&host);
    let calls = Arc::new(Mutex::new(0));
    let seen = calls.clone();
    host.event_bus()
        .subscribe(
            "external",
            "replace",
            Arc::new(move |_, _| {
                let mut count = seen.lock().unwrap();
                *count += 1;
                if *count == 1 {
                    weak.upgrade().unwrap().reload_mod("probe").unwrap();
                }
            }),
        )
        .unwrap();
    let fire = || fake.call_i64(0x1_4000_1000, [0; 4], &|_| 5);
    assert_eq!(fire(), 5);
    assert_eq!(*calls.lock().unwrap(), 1);
    host.run_frame(0.016);
    assert!(host
        .frame_stats()
        .iter()
        .filter(|s| s.mod_id == "probe")
        .all(|s| s.hook_calls == 0 && s.runs == 0));
    assert_eq!(fire(), 7);
    host.run_frame(0.016);
    assert!(host
        .frame_stats()
        .iter()
        .any(|s| s.mod_id == "probe" && s.hook_calls == 1));
}

#[test]
fn lua_calls_a_game_function_through_its_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let m = script_mod(
        tmp.path(),
        "caller",
        &[
            "player.get_health",
            "player.apply_float_damage",
            "player.no_proto",
            "player.too_many_args",
            "player.gone",
        ],
        r#"
            local call = fablex.addr.call
            ints = { call("player.get_health", 0x5000, 1, 2.0, 3) }
            floats = { call("player.apply_float_damage", nil, 4) }
            errors = {}
            for _, args in ipairs({
                { "player.get_health", 1, 2, 3 },             -- one missing
                { "player.get_health", 1, 2, 3, 4, 5 },       -- one too many
                { "player.get_health", 1, 2.5, 3, 4 },        -- would lose the fraction
                { "player.get_health", 1, true, 3, 4 },       -- wrong type
                { "player.get_health", 1.5, 2, 3, 4 },        -- not an address
                { "player.get_health", 1, -1, 3, 4 },         -- the game side says no
                { "player.no_proto" },
                { "player.too_many_args", 1, 2, 3, 4, 5, 6, 7, 8, 9 },
            }) do
                local ok, err = call(table.unpack(args))
                errors[#errors + 1] = tostring(ok) .. ": " .. tostring(err)
            end
            undeclared_ok, undeclared = pcall(call, "player.apply_damage", 1, 2, 3, 4)
            -- A hook on the function sees calls too, and may call it again.
            fablex.addr.hook("player.get_health", function(args, original)
                if args[2] == 7 then
                    local _, inner = call("player.get_health", 0, 1, 0, 0)
                    return original() + inner
                end
                return original() + 1000
            end)
            hooked = { call("player.get_health", 0, 7, 0, 0) }
            -- A hook that always calls the function it hooks is stopped, not the game.
            depth = 0
            fablex.addr.hook("player.apply_float_damage", function(args, original)
                depth = depth + 1
                local ok, err = call("player.apply_float_damage", 0, 1)
                if not ok then stopped = err end
                return original()
            end)
            looped = { call("player.apply_float_damage", 0, 1) }
            looped_again = { call("player.apply_float_damage", 0, 1) }
        "#,
    );
    host.load_resolved_mods(&[m], None);
    let get = |expr: &str| host.eval_json_in_mod("caller", "t", expr).unwrap();
    assert_eq!(get("return ints"), json!([true, 321]));
    assert_eq!(get("return floats"), json!([true, 8.0]));
    assert_eq!(get("return hooked"), json!([true, 7 + 1001]));
    assert_eq!(get("return undeclared_ok"), json!(false));
    assert_eq!(get("return looped"), json!([true, 2.0]));
    assert_eq!(get("return looped_again"), json!([true, 2.0]));
    assert_eq!(get("return depth"), json!(2 * MAX_NESTED_CALLS));
    assert!(get("return stopped")
        .as_str()
        .unwrap()
        .contains("inside each other"));
    let errors = get("return errors");
    for (got, want) in errors.as_array().unwrap().iter().zip([
        "argument 4 of 'player.get_health' must be a whole number, not nil",
        "takes 4 argument(s), got 5",
        "argument 2 of 'player.get_health' must be a whole number, not 2.5",
        "argument 2 of 'player.get_health' must be a whole number, not boolean",
        "argument 1 of 'player.get_health' must be an address or nil",
        "caller was refused",
        "no `prototype`",
        "at most 8",
    ]) {
        let got = got.as_str().unwrap();
        assert!(
            got.starts_with("false: ") && got.contains(want),
            "{got}\nwant {want}"
        );
    }
    assert_eq!(errors.as_array().unwrap().len(), 8);
}
