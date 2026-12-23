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

    fn unhook_all(&self, mod_id: &str, _side: fablex_bridge_api::ModSide) {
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

const HEALTH: u64 = 0x1_4000_1000;

/// Loads one mod that may use every test ID, and makes this thread the frame thread.
fn threads_host(
    dir: &std::path::Path,
    lua: &str,
) -> (
    Arc<FakeAddressing>,
    Arc<ScriptHost>,
    impl Fn(&str) -> serde_json::Value,
) {
    let fake = Arc::new(FakeAddressing::default());
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let m = script_mod(dir, "threads", &["player.get_health"], lua);
    host.load_resolved_mods(&[m], None);
    host.run_frame(0.016);
    let eval = Arc::clone(&host);
    (fake, host, move |expr: &str| {
        eval.eval_json_in_mod("threads", "t", &format!("return {expr}"))
            .unwrap()
    })
}

/// Calls the hooked function from a new thread. The game's own answer is 5.
fn call_on_other_thread(fake: &Arc<FakeAddressing>) -> std::thread::JoinHandle<i64> {
    let fake = Arc::clone(fake);
    std::thread::spawn(move || fake.call_i64(HEALTH, [0; 4], &|_| 5))
}

fn messages(host: &ScriptHost, code: &str) -> Vec<String> {
    let (logs, _) = host.logs_since(0);
    logs.into_iter()
        .map(|l| l.message)
        .filter(|m| m.contains(code))
        .collect()
}

#[test]
fn a_hook_changes_the_result_on_any_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            hits = 0
            fablex.addr.hook("player.get_health", function(args, original)
                hits = hits + 1
                return original() + 1000
            end)
        "#,
    );
    assert_eq!(fake.call_i64(HEALTH, [0; 4], &|_| 5), 1005);
    for _ in 0..2 {
        assert_eq!(call_on_other_thread(&fake).join().unwrap(), 1005);
    }
    assert_eq!(eval("hits"), json!(3));

    let stats = host.hook_call_stats();
    assert_eq!(stats.len(), 1);
    assert_eq!(
        (stats[0].mod_id.as_str(), stats[0].id.as_str()),
        ("threads", "player.get_health")
    );
    assert_eq!((stats[0].calls, stats[0].other_thread_calls), (3, 2));
    assert_eq!((stats[0].threads, stats[0].skipped), (3, 0));
    // Told once, not per call or per thread.
    assert_eq!(messages(&host, "FX-I414").len(), 1);
    assert_eq!(messages(&host, "FX-W414").len(), 0);

    host.reload_mod("threads").unwrap();
    assert!(host.hook_call_stats().is_empty());
}

/// The frame thread is inside a mod's `on_tick` and waits for the thread that calls the hook.
#[test]
fn a_hook_gives_up_when_the_frame_thread_waits_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            hits = 0
            fablex.addr.hook("player.get_health", function(args, original)
                hits = hits + 1
                return original() + 1000
            end)
            function on_tick() fablex.events.emit("wait", {}) end
        "#,
    );
    let took = Arc::new(Mutex::new(Vec::new()));
    let (seen, worker) = (took.clone(), fake.clone());
    host.event_bus()
        .subscribe(
            "game",
            "wait",
            Arc::new(move |_, _| {
                let start = std::time::Instant::now();
                let value = call_on_other_thread(&worker).join().unwrap();
                seen.lock().unwrap().push((value, start.elapsed()));
            }),
        )
        .unwrap();
    for _ in 0..12 {
        host.run_frame(0.016);
    }
    let took = took.lock().unwrap();
    assert_eq!(took.len(), 12);
    for (value, time) in took.iter() {
        assert_eq!(*value, 5);
        assert!(*time < Duration::from_secs(1), "{time:?}");
    }
    assert_eq!(eval("hits"), json!(0));
    assert_eq!(host.hook_call_stats()[0].skipped, 12);
    // For the first and the tenth.
    assert_eq!(messages(&host, "FX-W414").len(), 2);
    assert_eq!(call_on_other_thread(&fake).join().unwrap(), 1005);
}

/// The game's function waits for a whole frame, in which the same mod runs `on_tick`.
#[test]
fn nothing_is_locked_while_the_original_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            ticks = 0
            fablex.addr.hook("player.get_health", function(args, original)
                local before = ticks
                local value = original()
                return value + (ticks - before) * 100
            end)
            function on_tick() ticks = ticks + 1 end
        "#,
    );
    let (inside, is_inside) = std::sync::mpsc::channel();
    let (go, may_go) = std::sync::mpsc::channel::<()>();
    let worker = {
        let fake = Arc::clone(&fake);
        std::thread::spawn(move || {
            fake.call_i64(HEALTH, [0; 4], &|_| {
                inside.send(()).unwrap();
                may_go.recv_timeout(Duration::from_secs(10)).unwrap();
                5
            })
        })
    };
    is_inside.recv_timeout(Duration::from_secs(10)).unwrap();
    let ticks = eval("ticks").as_i64().unwrap();
    host.run_frame(0.016);
    assert_eq!(eval("ticks"), json!(ticks + 1));
    go.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), 105);
    assert_eq!(host.hook_call_stats()[0].skipped, 0);
}

/// Lua is free before the original and busy after it: the game's own result counts.
#[test]
fn a_hook_that_cannot_finish_keeps_the_original_result() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            finished = 0
            fablex.addr.hook("player.get_health", function(args, original)
                local value = original()
                finished = finished + 1
                return value + 1000
            end)
            function on_tick() if armed then fablex.events.emit("wait", {}) end end
        "#,
    );
    let (inside, is_inside) = std::sync::mpsc::channel();
    let (go, may_go) = std::sync::mpsc::channel::<()>();
    let calls = Arc::new(Mutex::new(0));
    let worker = {
        let (fake, calls) = (Arc::clone(&fake), calls.clone());
        std::thread::spawn(move || {
            fake.call_i64(HEALTH, [0; 4], &|_| {
                *calls.lock().unwrap() += 1;
                inside.send(()).unwrap();
                may_go.recv_timeout(Duration::from_secs(10)).unwrap();
                5
            })
        })
    };
    is_inside.recv_timeout(Duration::from_secs(10)).unwrap();
    let result = Arc::new(Mutex::new(None));
    let slot = result.clone();
    let worker = Mutex::new(Some(worker));
    host.event_bus()
        .subscribe(
            "game",
            "wait",
            Arc::new(move |_, _| {
                if let Some(worker) = worker.lock().unwrap().take() {
                    go.send(()).unwrap();
                    *slot.lock().unwrap() = Some(worker.join().unwrap());
                }
            }),
        )
        .unwrap();
    eval("(function() armed = true end)()");
    host.run_frame(0.016);
    assert_eq!(*result.lock().unwrap(), Some(5));
    assert_eq!(*calls.lock().unwrap(), 1, "the original runs once");
    assert_eq!(eval("finished"), json!(0));
    assert_eq!(host.hook_call_stats()[0].skipped, 1);
    assert_eq!(call_on_other_thread(&fake).join().unwrap(), 1005);
}

#[test]
fn a_reload_during_the_original_keeps_its_result() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, _) = threads_host(
        tmp.path(),
        r#"
            fablex.addr.hook("player.get_health", function(args, original)
                return original() + 1000
            end)
        "#,
    );
    let calls = Mutex::new(0);
    let value = fake.call_i64(HEALTH, [0; 4], &|_| {
        *calls.lock().unwrap() += 1;
        host.reload_mod("threads").unwrap();
        5
    });
    assert_eq!((value, *calls.lock().unwrap()), (5, 1));
    assert_eq!(fake.call_i64(HEALTH, [0; 4], &|_| 5), 1005);
}

#[test]
fn original_works_wherever_the_callback_calls_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            fablex.addr.hook("player.get_health", function(args, original)
                local how = args[2]
                if how == 1 then
                    local ok, value = pcall(original)
                    return ok and value + 1 or -1
                elseif how == 2 then
                    return coroutine.wrap(function() return original() + 2 end)()
                elseif how == 3 then
                    local list = { 2, 1 }
                    local value
                    table.sort(list, function(a, b) value = original(); return a < b end)
                    return value + 3
                elseif how == 4 then
                    return original(nil, 40) + original(nil, 2)
                elseif how == 5 then
                    kept = original
                    return 50
                elseif how == 6 then
                    coroutine.yield()
                elseif how == 7 then
                    while true do original() end
                elseif how == 8 then
                    original()
                    error("after the original")
                end
            end)
        "#,
    );
    let calls = Mutex::new(0);
    let call = |how: i64| {
        *calls.lock().unwrap() = 0;
        fake.call_i64(HEALTH, [0, how, 0, 0], &|a| {
            *calls.lock().unwrap() += 1;
            a[1] * 100
        })
    };
    assert_eq!(call(1), 101);
    assert_eq!(call(2), 202);
    assert_eq!(call(3), 303);
    assert_eq!(call(4), 4200);
    assert_eq!((call(5), *calls.lock().unwrap()), (50, 0));
    let late = eval("select(2, pcall(kept))");
    assert!(
        late.as_str()
            .unwrap()
            .contains("while its hook callback is running"),
        "{late}"
    );
    // A return value of nil keeps the original's result.
    assert_eq!((call(9), *calls.lock().unwrap()), (900, 1));
    assert_eq!((call(6), *calls.lock().unwrap()), (600, 1));
    assert_eq!(messages(&host, "a hook callback cannot pause").len(), 1);
    assert_eq!((call(8), *calls.lock().unwrap()), (800, 1));
    // The instruction limit ends a callback that never stops calling the original.
    assert_eq!(call(7), 700);
}

#[test]
fn a_hook_on_another_thread_leaves_the_rest_to_the_frame_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let (fake, host, eval) = threads_host(
        tmp.path(),
        r#"
            heard = {}
            fablex.events.on("threads.hit", function(p) heard[#heard + 1] = p.n end)
            fablex.addr.hook("player.get_health", function(args, original)
                emitted = fablex.events.emit("threads.hit", { n = 1 })
                heard_in_hook = #heard
                answer, answer_err = fablex.interop.call("other/api", "ping")
                lease_ok, lease_err = pcall(fablex.leases.acquire, { kind = "tag", tag = "x" })
                acted = fablex.act.show_toast("hi")
                fablex.after(0, function() later, later_err = fablex.interop.call("other/api", "ping") end)
                return original() + 1000
            end)
        "#,
    );
    host.interop()
        .provide(
            "other",
            "api",
            "1.0.0",
            fablex_script::ProviderKind::Native,
            vec!["ping".to_owned()],
            Arc::new(|_, _| Ok(json!("pong"))),
            0,
        )
        .unwrap();
    assert_eq!(call_on_other_thread(&fake).join().unwrap(), 1005);
    assert_eq!(eval("{ emitted, heard_in_hook }"), json!([0, 0]));
    assert_eq!(eval("answer"), json!(null));
    for text in ["tostring(answer_err)", "tostring(lease_err)"] {
        let text = eval(text);
        assert!(text.as_str().unwrap().contains("fablex.after(0"), "{text}");
    }
    assert_eq!(eval("acted.reason"), json!("wrong_thread"));
    host.run_frame(0.016);
    assert_eq!(eval("{ heard[1], #heard }"), json!([1, 1]));
    assert_eq!(eval("{ later, later_err }"), json!(["pong"]));

    // On the frame thread all of it works at once.
    assert_eq!(fake.call_i64(HEALTH, [0; 4], &|_| 5), 1005);
    assert_eq!(eval("{ emitted, answer, #heard }"), json!([1, "pong", 2]));
}

/// Two mods that call each other, hooks on four threads, frames and reloads, all at once.
#[test]
fn hooks_on_many_threads_never_deadlock() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));
    let source = |other: &str| {
        format!(
            r#"
                fablex.events.on("to.{other}", function() heard = (heard or 0) + 1 end)
                fablex.addr.hook("player.get_health", function(args, original)
                    if args[2] == 0 then
                        -- Refused when too many events wait for the next frame.
                        pcall(fablex.events.emit, "ping", {{}})
                        fablex.addr.call("player.get_health", 0, 1, 0, 0)
                    end
                    return original() + 1
                end)
                function on_tick()
                    fablex.events.emit("to.{other}", {{}})
                    fablex.addr.call("player.get_health", 0, 1, 0, 0)
                end
            "#
        )
    };
    let mods = [
        script_mod(tmp.path(), "mod_a", &["player.get_health"], &source("b")),
        script_mod(tmp.path(), "mod_b", &["player.get_health"], &source("a")),
    ];
    host.load_resolved_mods(&mods, None);
    host.run_frame(0.016);

    let (done, is_done) = std::sync::mpsc::channel();
    let (fake_all, host_all) = (fake.clone(), host.clone());
    std::thread::spawn(move || {
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let value = fake_all.call_i64(HEALTH, [0; 4], &|_| 5);
                        assert!((5..=7).contains(&value), "{value}");
                    }
                });
            }
            for frame in 0..200 {
                host_all.run_frame(0.016);
                if frame % 50 == 49 {
                    // Lua may be busy for longer than a reload waits, on a slow machine.
                    while host_all.reload_mod("mod_a").is_err() {
                        std::thread::yield_now();
                    }
                }
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        done.send(()).unwrap();
    });
    is_done
        .recv_timeout(Duration::from_secs(60))
        .expect("no deadlock");
    let stats = host.hook_call_stats();
    assert!(stats.iter().any(|s| s.other_thread_calls > 0), "{stats:?}");
    // Nothing above counts as a fault of the mods, and both hooks still work.
    assert_eq!(fake.call_i64(HEALTH, [0; 4], &|_| 5), 7);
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
