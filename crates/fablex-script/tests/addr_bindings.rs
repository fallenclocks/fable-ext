//! `fablex.addr` Lua bindings against an in-memory address/hook provider.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_addrlib::{Addressing, HookError, ScriptedHookFn};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::ScriptHost;
use serde_json::json;

#[derive(Default)]
struct FakeAddressing {
    hooks: Mutex<BTreeMap<u64, (String, ScriptedHookFn)>>,
    reserved_seams: Mutex<BTreeMap<u64, String>>,
}

impl FakeAddressing {
    fn call(&self, target: u64, args: [u64; 4], original: &dyn Fn([u64; 4]) -> u64) -> u64 {
        let cb = self
            .hooks
            .lock()
            .unwrap()
            .get(&target)
            .map(|(_, cb)| Arc::clone(cb));
        match cb {
            Some(cb) => cb(args, original),
            None => original(args),
        }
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
    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!()
    }
    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        cb: ScriptedHookFn,
    ) -> Result<u64, HookError> {
        let mut hooks = self.hooks.lock().unwrap();
        if let Some((owner, _)) = hooks.get(&target) {
            return Err(HookError::Conflict {
                target,
                owner: owner.clone(),
            });
        }
        hooks.insert(target, (mod_id.to_owned(), cb));
        Ok(target)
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
    fn unhook_all(&self, mod_id: &str) {
        self.hooks
            .lock()
            .unwrap()
            .retain(|_, (owner, _)| owner != mod_id);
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
fn lua_hooks_resolve_and_build_info() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeAddressing::default());
    let host = ScriptHost::with_mock_bridge();
    host.set_addressing(Some(fake.clone() as Arc<dyn Addressing>));

    let god_mode = script_mod(
        tmp.path(),
        "god_mode",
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
            -- Damage: halve the amount (2nd argument) and let the game apply it.
            fablex.addr.hook("player.apply_damage", function(args, original)
                original(nil, args[2] // 2)
            end)
            ok_undeclared = pcall(fablex.addr.resolve_id, "world.spawn_item")
        "#,
    );
    let rival = script_mod(
        tmp.path(),
        "rival",
        &["player.get_health"],
        r#"
            ok, err = pcall(fablex.addr.hook, "player.get_health", function() return 1 end)
            conflict = tostring(err)
        "#,
    );
    host.load_resolved_mods(&[god_mode, rival], None);

    assert_eq!(
        host.eval_json_in_mod("god_mode", "c", "return resolved")
            .unwrap(),
        json!(0x1_4000_1000u64)
    );
    assert_eq!(
        host.eval_json_in_mod("god_mode", "c", "return info.table_version")
            .unwrap(),
        json!(3)
    );
    assert_eq!(
        host.eval_json_in_mod("god_mode", "c", "return ok_undeclared")
            .unwrap(),
        json!(false)
    );
    let conflict = host
        .eval_json_in_mod("rival", "c", "return conflict")
        .unwrap();
    assert!(
        conflict
            .as_str()
            .unwrap()
            .contains("already hooked by mod 'god_mode'"),
        "{conflict}"
    );

    // Simulate the game calling the hooked functions.
    let health = fake.call(0x1_4000_1000, [0x5000, 0, 0, 0], &|_| 120);
    assert_eq!(health, 999);
    let health = fake.call(0x1_4000_1000, [0x5000, 0, 0, 0], &|_| 1500);
    assert_eq!(health, 1500);
    let seen = Mutex::new(Vec::new());
    let ret = fake.call(0x1_4000_2000, [0x5000, 80, 0, 0], &|a| {
        seen.lock().unwrap().push(a);
        7
    });
    assert_eq!(ret, 7, "nil return passes the original's result through");
    assert_eq!(seen.lock().unwrap().as_slice(), &[[0x5000, 40, 0, 0]]);
    assert_eq!(
        host.eval_json_in_mod("god_mode", "c", "return calls")
            .unwrap(),
        json!(2)
    );

    // Unloading the mod removes its hooks.
    host.unload_mod("god_mode");
    assert!(fake.hooks.lock().unwrap().is_empty());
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
    assert_eq!(fake.call(0x1_4000_1000, [0; 4], &|_| 55), 55);
    assert_eq!(
        host.mod_status("buggy"),
        Some(fablex_script::ModVmStatus::Active)
    );
    // Two more strikes suspend the mod (hook stays registered, calls fall through to original).
    assert_eq!(fake.call(0x1_4000_1000, [0; 4], &|_| 55), 55);
    assert_eq!(fake.call(0x1_4000_1000, [0; 4], &|_| 55), 55);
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
        assert_eq!(fake.call(0x1_4000_1000, [0; 4], &|_| 55), 55);
    }
    assert!(host.is_quarantined("buggy"));
    assert!(
        fake.hooks.lock().unwrap().is_empty(),
        "quarantine detaches hooks"
    );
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
    assert!(fake.hooks.lock().unwrap().is_empty());
}
