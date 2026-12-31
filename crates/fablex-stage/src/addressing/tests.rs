use std::collections::BTreeMap;
use std::sync::Mutex;

use fablex_addrlib::testing::{sample_game, sample_table_json, DEFAULT_IMAGE_BASE};

use super::*;

fn resolution(known: bool, failed: &[&str]) -> Resolution {
    Resolution {
        exe_sha256: "0123456789abcdef".into(),
        known_build: known,
        table_version: 3,
        resolved: BTreeMap::new(),
        failed: failed
            .iter()
            .map(|id| {
                (
                    (*id).to_owned(),
                    fablex_addrlib::resolver::ResolveFailure {
                        attempts: vec!["no match".into()],
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn game_update_notice_only_on_unknown_builds() {
    assert_eq!(game_update_notice(&resolution(true, &[]), Some(1), 0), None);
    let msg = game_update_notice(&resolution(false, &["a", "b"]), Some(987), 2).unwrap();
    assert!(msg.contains("Steam build 987"), "{msg}");
    assert!(msg.contains("fablex-ids-987.zip"), "{msg}");
    assert!(msg.contains("found 0 of 2"), "{msg}");
    assert!(msg.contains("2 mods that need the rest"), "{msg}");
    assert!(msg.contains(GAME_UPDATES_URL), "{msg}");
    assert_eq!(game_update_notice(&resolution(false, &[]), None, 0), None);
    let msg = game_update_notice(&resolution(false, &["a"]), None, 0).unwrap();
    assert!(msg.contains("game build 0123456789ab"), "{msg}");
    assert!(msg.contains("No mods had to be switched off"), "{msg}");
}

/// Records detours instead of patching code; the "trampoline" is the target
/// itself, so calling a recorded detour exercises the full dispatch path.
#[derive(Default)]
struct RecordingBackend {
    detours: Mutex<BTreeMap<usize, (usize, bool)>>,
}

impl HookBackend for Arc<RecordingBackend> {
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        self.detours.lock().unwrap().insert(target, (detour, false));
        Ok(target)
    }
    fn enable(&self, target: usize) -> Result<(), String> {
        self.detours.lock().unwrap().get_mut(&target).unwrap().1 = true;
        Ok(())
    }
    fn disable(&self, target: usize) -> Result<(), String> {
        self.detours.lock().unwrap().get_mut(&target).unwrap().1 = false;
        Ok(())
    }
}

impl RecordingBackend {
    fn enabled(&self, target: usize) -> bool {
        self.detours
            .lock()
            .unwrap()
            .get(&target)
            .is_some_and(|d| d.1)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn raw_detour(&self, target: usize) -> Option<usize> {
        self.detours.lock().unwrap().get(&target).map(|(d, _)| *d)
    }

    fn call_four_ints(&self, target: usize, a: u64, b: u64, c: u64, d: u64) -> u64 {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            type Fn4 = extern "C" fn(u64, u64, u64, u64) -> u64;
            let detour = self.raw_detour(target).expect("detour recorded");
            // SAFETY: `detour` is a live W^X x64 stub pointing to `fablex_script_hook_entry`.
            let f: Fn4 = unsafe { core::mem::transmute::<*const (), Fn4>(detour as *const ()) };
            f(a, b, c, d)
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            type Fn4 = extern "C" fn(u64, u64, u64, u64) -> u64;
            let (detour, _) = *self.detours.lock().unwrap().get(&target).expect("detour");
            let slot = detour.wrapping_sub(0xF000_0000);
            let mut frame = RawCallFrame::default();
            frame.ints[0] = a;
            frame.ints[1] = b;
            frame.ints[2] = c;
            frame.ints[3] = d;
            dispatch_slot_with_frame(slot, &mut frame, &|orig, cf| {
                // SAFETY: Test targets have the `Fn4` signature.
                let f: Fn4 = unsafe { core::mem::transmute::<*const (), Fn4>(orig as *const ()) };
                cf.ret_int = f(cf.ints[0], cf.ints[1], cf.ints[2], cf.ints[3]);
            });
            frame.ret_int
        }
    }
}

fn four_ints() -> FunctionPrototype {
    FunctionPrototype::four_ints()
}

fn int_arg(args: &[HookArgValue], idx: usize) -> i64 {
    match args.get(idx).copied() {
        Some(HookArgValue::Int(i)) => i,
        Some(HookArgValue::Ptr(p)) => p as i64,
        _ => 0,
    }
}

extern "C" fn game_add(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
    a + b
}

extern "C" fn game_mul(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
    a * b
}

fn host_with(backend: Arc<RecordingBackend>) -> AddressingHost {
    AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend))
}

static GAME_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

extern "C" fn game_counted(a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
    GAME_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    a + 1
}

extern "C" fn game_sub(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
    a - b
}

#[test]
fn panicking_callback_after_original_does_not_rerun_it() {
    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));
    let target = game_counted as *const () as usize as u64;
    host.hook_scripted(
        "panicky",
        target,
        0,
        four_ints(),
        Arc::new(|args, original| {
            let _ = original(args);
            panic!("callback fault after the original ran");
        }),
    )
    .unwrap();
    let before = GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(backend.call_four_ints(target as usize, 41, 0, 0, 0), 42);
    assert_eq!(
        GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst) - before,
        1,
        "the original must run exactly once"
    );
    host.unhook_all("panicky", ModSide::Lua);
}

#[test]
fn blocked_hooks_name_the_setting_and_change_nothing() {
    let host =
        AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(BlockedBackend));
    let err = host
        .hook_scripted(
            "lua_mod",
            game_sub as *const () as usize as u64,
            0,
            four_ints(),
            Arc::new(|a, o| o(a)),
        )
        .unwrap_err();
    assert!(err.to_string().contains("block_game_hooks"), "{err}");
    assert!(host.active_hooks().is_empty());
}

#[test]
fn remove_all_hooks_unpatches_while_host_is_still_referenced() {
    let backend = Arc::new(RecordingBackend::default());
    let host = Arc::new(host_with(Arc::clone(&backend)));
    let target = game_sub as *const () as usize as u64;
    host.hook_scripted(
        "lua_mod",
        target,
        0,
        four_ints(),
        Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 5)),
    )
    .unwrap();
    // Something else (a script host, a stray callback) still holds the host, so
    // Drop would not run: shutdown must unpatch explicitly.
    let _still_held = Arc::clone(&host);
    assert!(backend.enabled(target as usize));
    host.remove_all_hooks();
    assert!(!backend.enabled(target as usize));
    assert!(host.active_hooks().is_empty());
}

/// Sledgehammer's side of [`RecordingBackend`]: the same recording, behind
/// `sledgehammer_hook::HookBackend`.
struct ShRecording(Arc<RecordingBackend>);

impl sledgehammer_hook::HookBackend for ShRecording {
    fn create(&self, target: usize, detour: usize) -> Result<usize, sledgehammer_hook::HookError> {
        HookBackend::create(&self.0, target, detour).map_err(|m| {
            sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
        })
    }
    fn enable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
        HookBackend::enable(&self.0, target).map_err(|m| {
            sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
        })
    }
    fn disable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
        HookBackend::disable(&self.0, target).map_err(|m| {
            sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
        })
    }
}

extern "C" fn game_xor(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
    a ^ b
}

#[test]
fn scripted_hook_runs_on_sledgehammer_backend() {
    let recording = Arc::new(RecordingBackend::default());
    let backend = SledgehammerHooks::new(Box::new(ShRecording(Arc::clone(&recording))));
    let host = AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend));
    let target = game_xor as *const () as usize as u64;
    host.hook_scripted(
        "sh_mod",
        target,
        0,
        four_ints(),
        Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 1)),
    )
    .unwrap();
    assert!(recording.enabled(target as usize));
    assert_eq!(
        recording.call_four_ints(target as usize, 0b1100, 0b1010, 0, 0),
        0b0110 + 1
    );
    host.unhook_all("sh_mod", ModSide::Lua);
    assert!(!recording.enabled(target as usize));
}

#[test]
fn sledgehammer_errors_keep_their_message() {
    let backend = SledgehammerHooks::new(Box::new(sledgehammer_hook::UnsupportedBackend));
    let err = HookBackend::create(&backend, 0x1000, 0x2000).unwrap_err();
    assert_eq!(err, "function hooks are only available on Windows x64");
    assert!(HookBackend::disable(&backend, 0x1000).is_ok());
}

#[cfg(not(windows))]
#[test]
fn both_runtimes_refuse_hooks_off_windows() {
    for runtime in [crate::CoreRuntime::Fablex, crate::CoreRuntime::Sledgehammer] {
        assert!(platform_backend_for(runtime).create(1, 2).is_err());
    }
}

#[test]
fn file_sha256_matches_known_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("game.exe");
    std::fs::write(&path, b"abc").unwrap();
    assert_eq!(
        file_sha256(&path).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn scripted_hook_chains_in_load_order_and_unhooks_cleanly() {
    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));
    let target = game_add as *const () as usize as u64;

    // Higher load_order_index installs first, lower installs second: lower must still run first.
    let second = host
        .hook_scripted(
            "second_mod",
            target,
            5,
            four_ints(),
            Arc::new(|args, original| {
                let a = int_arg(args, 0) + 10;
                let mut next = args.to_vec();
                next[0] = HookArgValue::Int(a);
                HookArgValue::Int(original(&next).as_raw_u64() as i64 + 100)
            }),
        )
        .unwrap();
    assert!(second.existing_owners.is_empty());

    let first = host
        .hook_scripted(
            "first_mod",
            target,
            1,
            four_ints(),
            Arc::new(|args, original| {
                // Runs before second_mod: doubles arg 0, then adds 1000 to return.
                let a = int_arg(args, 0) * 2;
                let mut next = args.to_vec();
                next[0] = HookArgValue::Int(a);
                HookArgValue::Int(original(&next).as_raw_u64() as i64 + 1000)
            }),
        )
        .unwrap();
    assert_eq!(first.existing_owners, vec!["second_mod".to_owned()]);

    // Call flow: a=3 -> first_mod doubles to 6 -> second_mod adds 10 to 16
    // -> game_add(16, 4) = 20 -> second_mod +100 = 120 -> first_mod +1000 = 1120.
    assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 1120);

    // Wrong mod cannot unhook another mod's handle.
    assert_eq!(
        host.unhook("other_mod", first.handle),
        Err(HookError::UnknownHandle(first.handle))
    );

    // Unhooking first_mod leaves second_mod active and working!
    host.unhook("first_mod", first.handle).unwrap();
    assert!(backend.enabled(target as usize));
    // a=3 -> second_mod adds 10 -> 13 + 4 = 17 -> +100 = 117.
    assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 117);

    // Unhooking the last script mod disables the detour.
    host.unhook("second_mod", second.handle).unwrap();
    assert!(!backend.enabled(target as usize));
    assert!(host.active_hooks().is_empty());
    assert_eq!(host.active_script_targets(), 0);
    // A thread still holding the detour runs the original unchanged.
    assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 7);

    // Re-hooking (e.g. after hot reload) reuses the same thunk and detour.
    host.hook_scripted(
        "other_mod",
        target,
        0,
        four_ints(),
        Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 1)),
    )
    .unwrap();
    assert!(backend.enabled(target as usize));
    assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 8);
    // Natively hooking a target that a script owns is refused with Conflict.
    assert!(matches!(
        host.hook_native("plugin", target, 0x1234),
        Err(HookError::Conflict { .. })
    ));
    host.unhook_all("other_mod", ModSide::Lua);
    // Natively hooking a target that a script used earlier is still refused.
    assert!(matches!(
        host.hook_native("plugin", target, 0x1234),
        Err(HookError::Backend(_))
    ));
}

#[test]
fn panicking_callback_falls_back_to_original() {
    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));
    let target = game_mul as *const () as usize as u64;
    host.hook_scripted(
        "buggy",
        target,
        0,
        four_ints(),
        Arc::new(|_, _| panic!("script bug")),
    )
    .unwrap();
    assert_eq!(backend.call_four_ints(target as usize, 6, 7, 0, 0), 42);
    host.unhook_all("buggy", ModSide::Lua);
    assert!(host.active_hooks().is_empty());
}

#[test]
fn more_than_32_script_hooks_and_repeated_cycles_exhaust_nothing() {
    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));
    // Install 150 concurrent hooks (exceeding both the old 32-slot limit and a 128-stub page).
    let mut handles = Vec::new();
    for i in 0..150u64 {
        let target = 0x2_0000_0000 + i * 0x10;
        let inst = host
            .hook_scripted(
                "many_mod",
                target,
                0,
                four_ints(),
                Arc::new(|args, orig| orig(args)),
            )
            .expect("installing > 32 hooks must succeed");
        handles.push(inst.handle);
    }
    assert_eq!(host.active_script_targets(), 150);
    for h in handles {
        host.unhook("many_mod", h).unwrap();
    }
    assert_eq!(host.active_script_targets(), 0);
    assert!(host.active_hooks().is_empty());

    // 100 install/remove cycles on overlapping targets exhaust nothing and reuse slots.
    for cycle in 0..100u64 {
        let target = 0x2_0000_0000 + (cycle % 40) * 0x10;
        let inst = host
            .hook_scripted(
                "cycle_mod",
                target,
                0,
                four_ints(),
                Arc::new(|args, orig| orig(args)),
            )
            .expect("repeated hook/unhook cycles must succeed");
        host.unhook("cycle_mod", inst.handle).unwrap();
    }
    assert_eq!(host.active_script_targets(), 0);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn x64_register_preserving_thunk_handles_floats_six_args_and_f64_return() {
    use fablex_addrlib::{ParamType, ReturnType};

    extern "C" fn damage_ptr_f32(actor: u64, amount: f32) -> f32 {
        // Mix both actor low bits and amount so corruption of either register is detected.
        amount + (actor & 0xFF) as f32
    }
    extern "C" fn sum_six_ints(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
        a + b * 10 + c * 100 + d * 1_000 + e * 10_000 + f * 100_000
    }
    extern "C" fn scale_f64(actor: u64, mult: f64) -> f64 {
        (actor as f64) * mult
    }

    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));

    // 1. (ptr, f32) -> f32: pass-through AND script modification.
    let t_dmg = damage_ptr_f32 as *const () as usize as u64;
    let p_dmg = FunctionPrototype {
        args: vec![ParamType::Ptr, ParamType::F32],
        ret: ReturnType::F32,
    };
    let h_pass = host
        .hook_scripted(
            "pass_mod",
            t_dmg,
            0,
            p_dmg.clone(),
            Arc::new(|args, orig| orig(args)),
        )
        .unwrap()
        .handle;
    let dmg_fn: extern "C" fn(u64, f32) -> f32 =
        unsafe { core::mem::transmute(backend.raw_detour(t_dmg as usize).unwrap() as *const ()) };
    assert!((dmg_fn(0x1234_0005, 42.5) - 47.5).abs() < 1e-5);
    host.unhook("pass_mod", h_pass).unwrap();

    let h_half = host
        .hook_scripted(
            "half_dmg",
            t_dmg,
            0,
            p_dmg,
            Arc::new(|args, orig| {
                let HookArgValue::F32(amt) = args[1] else {
                    panic!("expected f32 arg[1], got {:?}", args[1]);
                };
                orig(&[args[0], HookArgValue::F32(amt * 0.5)])
            }),
        )
        .unwrap()
        .handle;
    let dmg_fn: extern "C" fn(u64, f32) -> f32 =
        unsafe { core::mem::transmute(backend.raw_detour(t_dmg as usize).unwrap() as *const ()) };
    // 50.0 * 0.5 + 5.0 = 30.0
    assert!((dmg_fn(0xABCD_0005, 50.0) - 30.0).abs() < 1e-5);
    host.unhook("half_dmg", h_half).unwrap();

    // 2. Six integer arguments (4 registers + 2 stack arguments).
    let t_six = sum_six_ints as *const () as usize as u64;
    let p_six = FunctionPrototype {
        args: vec![ParamType::Int; 6],
        ret: ReturnType::Int,
    };
    let h_six = host
        .hook_scripted(
            "six_mod",
            t_six,
            0,
            p_six,
            Arc::new(|args, orig| {
                // Add 1 to the 5th arg and 2 to the 6th arg (both on the stack!).
                let mut next = args.to_vec();
                let HookArgValue::Int(e) = next[4] else {
                    panic!("expected int arg[4]");
                };
                let HookArgValue::Int(f) = next[5] else {
                    panic!("expected int arg[5]");
                };
                next[4] = HookArgValue::Int(e + 1);
                next[5] = HookArgValue::Int(f + 2);
                orig(&next)
            }),
        )
        .unwrap()
        .handle;
    let six_fn: extern "C" fn(i64, i64, i64, i64, i64, i64) -> i64 =
        unsafe { core::mem::transmute(backend.raw_detour(t_six as usize).unwrap() as *const ()) };
    // (1, 2, 3, 4, 5+1, 6+2) -> 864321
    assert_eq!(six_fn(1, 2, 3, 4, 5, 6), 864_321);
    host.unhook("six_mod", h_six).unwrap();

    // 3. (ptr, f64) -> f64 return (pass-through + modified return).
    let t_f64 = scale_f64 as *const () as usize as u64;
    let p_f64 = FunctionPrototype {
        args: vec![ParamType::Ptr, ParamType::F64],
        ret: ReturnType::F64,
    };
    let h_f64 = host
        .hook_scripted(
            "f64_mod",
            t_f64,
            0,
            p_f64,
            Arc::new(|args, orig| {
                let HookArgValue::F64(val) = orig(args) else {
                    panic!("expected f64 return");
                };
                HookArgValue::F64(val + 0.75)
            }),
        )
        .unwrap()
        .handle;
    let f64_fn: extern "C" fn(u64, f64) -> f64 =
        unsafe { core::mem::transmute(backend.raw_detour(t_f64 as usize).unwrap() as *const ()) };
    // 10 * 2.5 + 0.75 = 25.75
    assert!((f64_fn(10, 2.5) - 25.75).abs() < 1e-9);
    host.unhook("f64_mod", h_f64).unwrap();
}

#[test]
fn native_hook_returns_trampoline_and_validates_input() {
    let backend = Arc::new(RecordingBackend::default());
    let host = host_with(Arc::clone(&backend));
    let target = 0x1_4000_1000u64;
    let (handle, original) = host.hook_native("plugin", target, 0xDEAD).unwrap();
    assert_eq!(original, target as usize);
    assert!(matches!(
        host.hook_native("plugin2", target, 0xBEEF),
        Err(HookError::Conflict { .. })
    ));
    assert!(matches!(
        host.hook_native("plugin", 0, 0xBEEF),
        Err(HookError::InvalidTarget(_))
    ));
    assert!(matches!(
        host.hook_native("plugin", 0x1_4000_2000, 0),
        Err(HookError::InvalidTarget(_))
    ));
    host.unhook("plugin", handle).unwrap();
    // Same detour may be re-installed; a different one needs a restart.
    let (_, again) = host.hook_native("plugin", target, 0xDEAD).unwrap();
    assert_eq!(again, target as usize);
    host.unhook_all("plugin", ModSide::Native);
    assert!(matches!(
        host.hook_native("plugin", target, 0xBEEF),
        Err(HookError::Backend(_))
    ));
}

#[test]
fn unsupported_backend_refuses_cleanly() {
    let host = AddressingHost::from_parts(
        None,
        0,
        GameBuildInfo::default(),
        Box::new(UnsupportedBackend),
    );
    assert!(matches!(
        host.hook_native("m", 0x1000, 0x2000),
        Err(HookError::Backend(_))
    ));
    assert!(host.resolve_id("player.apply_damage").is_err());
    assert_eq!(host.build_info()["table_version"], serde_json::Value::Null);
}

#[test]
fn boot_resolves_from_table_and_filters_required_ids() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
    std::fs::write(dir.path().join(ID_TABLE_RELATIVE_PATH), sample_table_json()).unwrap();
    let game = sample_game(0, false, true); // world.spawn_item ambiguous
    let mapped = game.builder.build_mapped();
    let build = GameBuildInfo {
        exe_sha256: Some("ab".repeat(32)),
        ..GameBuildInfo::default()
    };
    let (host, log) = AddressingHost::boot(
        AddressingBoot {
            mods_dir: dir.path(),
            build,
            image: Some((&mapped, DEFAULT_IMAGE_BASE)),
        },
        Box::new(UnsupportedBackend),
    );
    assert!(
        log.iter().any(|l| l.contains("4 resolved, 1 failed")),
        "{log:?}"
    );
    assert_eq!(
        host.resolve_id("player.apply_damage").unwrap(),
        DEFAULT_IMAGE_BASE + u64::from(game.expected[0].1)
    );
    assert!(host
        .resolve_id("world.spawn_item")
        .unwrap_err()
        .contains("FX-E303"));
    assert!(dir
        .path()
        .join("_runtime/addrlib")
        .join(format!("{}.json", "ab".repeat(32)))
        .exists());

    let info = host.build_info();
    assert_eq!(info["ids_resolved"], 4);
    assert_eq!(info["known_build"], false);

    // Hooks outside the image's code are refused.
    assert!(matches!(
        host.hook_native("m", 0x10, 0x20),
        Err(HookError::InvalidTarget(_))
    ));
}

/// A game with 40 functions, a vtable and unwind entries, loaded at `base`.
fn relocatable_game(base: u64, encrypted: bool) -> Vec<u8> {
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE, SCN_RDATA};
    let mut text = Blob::code(section_rva(0), 0x1000);
    let mut rdata = Blob::data(section_rva(1), 0x1000);
    let mut pdata = Blob::data(section_rva(2), 40 * 12);
    rdata.put(0x800, &[1, 0, 0, 0]);
    for i in 0..40u8 {
        let at = usize::from(i) * 0x40;
        let begin = text.put(at, &[0x48, 0x83, 0xEC, 0x28, 0xB0, i, 0xC3]);
        let entry = usize::from(i) * 12;
        pdata.put_u32(entry, begin);
        pdata.put_u32(entry + 4, begin + 0x20);
        pdata.put_u32(entry + 8, rdata.rva + 0x800);
    }
    let vtable = rdata.put_rtti_vtable(0x100, base, ".?AVPlayer@@", &[text.rva, text.rva + 0x40]);
    text.put_lea_rcx(0x10, vtable);
    if encrypted {
        for (i, b) in text.bytes.iter_mut().enumerate() {
            *b ^= (i as u8).wrapping_mul(37) ^ 0xA7;
        }
    }
    let (dir, size) = (pdata.rva, pdata.bytes.len() as u32);
    PeBuilder::new()
        .image_base(base)
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .section(".pdata", SCN_RDATA, pdata.bytes)
        .data_directory(3, dir, size)
        .build_mapped()
}

const RELOCATABLE_TABLE: &str = r#"{ "format": 1, "game": "fable", "table_version": 1, "ids": {
    "player.vtable": { "kind": "vtable", "signatures": [
        { "kind": "pattern", "pattern": "48 83 EC 28 B0 00 C3 ?? ?? ?? ?? ?? ?? ?? ?? ?? 48 8D 0D",
          "offset": 16, "rip": { "disp_at": 3, "insn_len": 7 } } ] },
    "player.jump": { "kind": "function", "signatures": [
        { "kind": "pattern", "pattern": "48 83 EC 28 B0 05 C3" } ] }
} }"#;

fn boot_relocatable(mods: &Path, base: u64, encrypted: bool) -> (AddressingHost, Vec<String>) {
    let mapped = relocatable_game(base, encrypted);
    AddressingHost::boot(
        AddressingBoot {
            mods_dir: mods,
            build: GameBuildInfo {
                exe_sha256: Some("cd".repeat(32)),
                ..GameBuildInfo::default()
            },
            image: Some((&mapped, base)),
        },
        Box::new(UnsupportedBackend),
    )
}

/// `#390`: a vtable ID keeps working when Windows loads the game somewhere else, and a start
/// that met encrypted code does not affect the next one.
#[test]
fn addresses_survive_a_new_load_address_and_a_start_with_encrypted_code() {
    use fablex_addrlib::testing::section_rva;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
    std::fs::write(dir.path().join(ID_TABLE_RELATIVE_PATH), RELOCATABLE_TABLE).unwrap();
    let (first, second) = (0x7FF6_1000_0000, 0x7FF7_2000_0000);

    let (host, log) = boot_relocatable(dir.path(), first, true);
    assert!(log.iter().any(|l| l.contains("still encrypted")), "{log:?}");
    let why = host.resolve_id("player.jump").unwrap_err();
    assert!(why.contains("not readable at start-up"), "{why}");

    for base in [first, first, second, second] {
        let (host, log) = boot_relocatable(dir.path(), base, false);
        let vtable = host.resolve_id("player.vtable");
        assert_eq!(
            vtable.map(|a| a - base),
            Ok(u64::from(section_rva(1)) + 0x168),
            "{log:?}"
        );
        assert_eq!(
            host.resolve_id("player.jump").map(|a| a - base),
            Ok(u64::from(section_rva(0)) + 0x140),
            "{log:?}"
        );
    }
}

#[test]
fn start_up_waits_a_limited_time_for_readable_code() {
    let base = DEFAULT_IMAGE_BASE;
    let run = |unreadable_copies: u32| {
        let (mut copies, mut waited) = (0, Duration::ZERO);
        let (image, log) = copy_readable_image(
            || {
                copies += 1;
                Some((relocatable_game(base, copies <= unreadable_copies), base))
            },
            |d| waited += d,
        );
        (image, log, waited)
    };
    let (image, log, waited) = run(0);
    assert_eq!(image, Some((relocatable_game(base, false), base)));
    assert_eq!((log, waited), (None, Duration::ZERO));

    let (image, log, waited) = run(2);
    assert_eq!(image, Some((relocatable_game(base, false), base)));
    assert!(log.unwrap().contains("it is now readable"));
    assert_eq!(waited, CODE_WAIT * 2);

    let (_, log, waited) = run(u32::MAX);
    assert!(log.unwrap().contains("still not readable"));
    assert_eq!(waited, CODE_WAIT * CODE_WAITS);

    // No image (not on Windows): nothing to wait for.
    let (image, log) = copy_readable_image(|| None, |_| panic!("must not wait"));
    assert_eq!((image, log), (None, None));
}

#[test]
fn boot_uses_bundled_table_and_a_newer_standalone_overrides_it() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("_bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join(BUNDLED_ID_TABLE_FILE), sample_table_json()).unwrap();
    let game = sample_game(0, false, true);
    let mapped = game.builder.build_mapped();
    let boot = |dir: &Path| {
        AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir,
                build: GameBuildInfo::default(),
                image: Some((&mapped, DEFAULT_IMAGE_BASE)),
            },
            Box::new(UnsupportedBackend),
        )
    };

    // Fresh install: only the table from the runtime zip.
    let (host, log) = boot(dir.path());
    assert!(
        log.iter().any(|l| l.contains("bundled with FableExt")),
        "{log:?}"
    );
    assert!(host.resolve_id("player.apply_damage").is_ok());
    let bundled_version = host.build_info()["table_version"].as_u64().unwrap();

    // A separately downloaded, newer table wins.
    let mut newer = IdTable::from_json(sample_table_json()).unwrap();
    newer.table_version = u32::try_from(bundled_version).unwrap() + 1;
    std::fs::write(bin.join(ID_TABLE_FILE), newer.to_json().unwrap()).unwrap();
    let (host, log) = boot(dir.path());
    assert!(
        log.iter().any(|l| l.contains("separately installed")),
        "{log:?}"
    );
    assert_eq!(
        host.build_info()["table_version"].as_u64(),
        Some(bundled_version + 1)
    );
}

fn field_mod(id: &str, requires: &[&str]) -> ResolvedMod {
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": id,
        "name": id,
        "version": "1.0.0",
        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        "requires_ids": requires,
    });
    ResolvedMod {
        mod_id: id.to_owned(),
        priority: 0,
        manifest: fablex_scene::ModManifest::from_json_value(manifest, Some(id), None).unwrap(),
        mod_dir: None,
        real_path: None,
        source_mod_name: None,
    }
}

fn boot_mock(world: &fablex_addrlib::MockWorld, table: &IdTable) -> AddressingHost {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
    std::fs::write(
        dir.path().join(ID_TABLE_RELATIVE_PATH),
        table.to_json().unwrap(),
    )
    .unwrap();
    let mapped = world.image_mapped();
    AddressingHost::boot(
        AddressingBoot {
            mods_dir: dir.path(),
            build: GameBuildInfo::default(),
            image: Some((&mapped, world.load_base())),
        },
        Box::new(UnsupportedBackend),
    )
    .0
}

#[test]
fn field_ids_follow_the_build_and_gate_required_ids() {
    use fablex_addrlib::MockWorld;
    for shift in [0, 0x30] {
        let world = MockWorld::new(0, shift);
        let host = boot_mock(&world, &MockWorld::table());
        let f = host.field("character.health").unwrap();
        assert_eq!(f.offset, 0x130 + shift);
        assert_eq!(f.value_type, fablex_bridge_api::ValueType::F32);
        assert!(host
            .resolve_id("character.health")
            .unwrap_err()
            .contains("field offset"));
        assert!(host
            .field("character.apply_damage")
            .unwrap_err()
            .contains("not a field"));
        assert!(host.field("nope.nope").unwrap_err().contains("not defined"));
        let kept = host.filter_required_ids(vec![field_mod("cheats", &["character.health"])]);
        assert!(kept.disabled.is_empty(), "{:?}", kept.diagnostics);
    }

    // A build where the health signature no longer matches disables only the mod that needs it.
    let mut table = MockWorld::table();
    let sig =
        r#"{ "kind": "field_disp", "pattern": "11 22 33 44 55 66", "disp_at": 2, "size": 4 }"#;
    table.ids.get_mut("character.health").unwrap().signatures =
        vec![serde_json::from_str(sig).unwrap()];
    let host = boot_mock(&MockWorld::new(0, 0), &table);
    let out = host.filter_required_ids(vec![
        field_mod("cheats", &["character.health"]),
        field_mod("gold", &["player.gold"]),
    ]);
    assert_eq!(out.disabled, ["cheats"]);
    assert_eq!(out.kept.len(), 1);
    assert!(
        out.diagnostics[0].to_string().contains("FX-E304"),
        "{}",
        out.diagnostics[0]
    );
}

/// What a native plugin does at load, through the C ABI only: resolve a function ID
/// and a field ID. The same compiled code runs against every build below.
fn plugin_on_load() -> Result<(u64, u32), fablex_abi::FablexStatus> {
    use fablex_abi::{FablexStatus, FablexStr};
    let mut address = 0u64;
    let (mut offset, mut ty) = (0u32, 0u32);
    // SAFETY: valid strings and out-pointers for the duration of each call.
    let st = unsafe {
        ffi::host_resolve_id(
            core::ptr::null_mut(),
            FablexStr::from_str("era_plugin"),
            FablexStr::from_str("character.apply_damage"),
            &mut address,
        )
    };
    if st != FablexStatus::Ok {
        return Err(st);
    }
    // SAFETY: as above.
    let st = unsafe {
        ffi::host_resolve_field(
            core::ptr::null_mut(),
            FablexStr::from_str("era_plugin"),
            FablexStr::from_str("character.health"),
            &mut offset,
            &mut ty,
        )
    };
    if st != FablexStatus::Ok {
        return Err(st);
    }
    Ok((address, offset))
}

/// One native build across ID tables (issue #107): a plugin that only uses IDs keeps
/// working on a later game build with a newer table, with no rebuild. The code moved
/// and a struct grew between the two builds; the plugin's code is the same.
#[test]
fn one_plugin_build_works_across_builds_and_id_tables() {
    use fablex_addrlib::MockWorld;
    let _lock = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let old_world = MockWorld::new(0, 0);
    let new_world = MockWorld::new(0x20, 0x30);
    let old_table = MockWorld::table();
    let mut new_table = MockWorld::table();
    new_table.table_version += 1;

    let mut seen = Vec::new();
    for (world, table) in [(&old_world, &old_table), (&new_world, &new_table)] {
        set_active(Some(Arc::new(boot_mock(world, table))));
        let got = plugin_on_load();
        set_active(None);
        let (address, offset) = got.expect("plugin resolves its IDs");
        // The address points at the real function on this build ...
        let rva = usize::try_from(address - world.load_base()).unwrap();
        assert_eq!(
            &world.image_mapped()[rva..rva + 5],
            &[0x48, 0x89, 0x6C, 0x24, 0x10],
            "apply_damage prologue"
        );
        // ... and the field offset is this build's.
        assert_eq!(offset, world.offsets.health);
        seen.push((address, offset));
    }
    assert_eq!(seen[1].0 - seen[0].0, 0x20, "function moved with the code");
    assert_eq!(seen[1].1 - seen[0].1, 0x30, "field moved with the struct");
}

/// An ID the new table no longer has fails only for the mods that require it; other
/// mods, and plugins that do not use it, load as before.
#[test]
fn id_dropped_from_new_table_disables_only_its_mods() {
    use fablex_addrlib::MockWorld;
    let _lock = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let world = MockWorld::new(0x20, 0x30);
    let mut table = MockWorld::table();
    table.table_version += 1;
    assert!(table.ids.remove("character.health").is_some());
    let host = Arc::new(boot_mock(&world, &table));

    let out = host.filter_required_ids(vec![
        field_mod("needs_health", &["character.health"]),
        field_mod("needs_gold", &["player.gold"]),
        field_mod("needs_nothing", &[]),
    ]);
    assert_eq!(out.disabled, ["needs_health"]);
    let kept: Vec<_> = out.kept.iter().map(|m| m.mod_id.as_str()).collect();
    assert_eq!(kept, ["needs_gold", "needs_nothing"]);
    assert!(out.diagnostics[0].to_string().contains("FX-E304"));
    assert!(out.diagnostics[0].to_string().contains("character.health"));

    // A plugin that calls resolve for the dropped ID gets a clean "not found", no crash.
    set_active(Some(Arc::clone(&host)));
    let got = plugin_on_load();
    set_active(None);
    assert_eq!(got, Err(fablex_abi::FablexStatus::ErrNotFound));
}

#[test]
fn native_resolve_field_reports_offset_and_type() {
    let _lock = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use fablex_abi::{FablexStatus, FablexStr};
    let world = fablex_addrlib::MockWorld::new(0, 0x10);
    let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
    set_active(Some(Arc::clone(&host)));
    let (mut off, mut ty) = (0u32, 0u32);
    let st = unsafe {
        ffi::host_resolve_field(
            core::ptr::null_mut(),
            FablexStr::from_str("m"),
            FablexStr::from_str("player.gold"),
            &mut off,
            &mut ty,
        )
    };
    let miss = unsafe {
        ffi::host_resolve_field(
            core::ptr::null_mut(),
            FablexStr::from_str("m"),
            FablexStr::from_str("character.apply_damage"),
            &mut off,
            core::ptr::null_mut(),
        )
    };
    set_active(None);
    assert_eq!(st, FablexStatus::Ok);
    assert_eq!(off, 0x1B0);
    assert_eq!(ty, fablex_abi::FABLEX_VALUE_I32);
    assert_eq!(miss, FablexStatus::ErrNotFound);
}

#[test]
fn boot_without_table_or_image_leaves_everything_unresolved() {
    let dir = tempfile::tempdir().unwrap();
    let (host, log) = AddressingHost::boot(
        AddressingBoot {
            mods_dir: dir.path(),
            build: GameBuildInfo::default(),
            image: None,
        },
        Box::new(UnsupportedBackend),
    );
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(host.resolution().is_none());
}

#[test]
fn reserved_seam_target_refuses_native_and_script_hooks_with_conflict() {
    let _lock = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use fablex_abi::{FablexStatus, FablexStr};

    let world = fablex_addrlib::MockWorld::new(0, 0);
    let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
    let target = host
        .reserve_seam_id("character.apply_damage", "combat.damage")
        .expect("character.apply_damage resolves in MockWorld");
    assert_eq!(host.reserved_seam(target).as_deref(), Some("combat.damage"));

    // Direct native hook returns HookError::Conflict naming the seam.
    let err = host
        .hook_native("bad_mod", target, 0xDEAD_BEEF)
        .expect_err("reserved seam target must refuse native hook");
    match &err {
        HookError::Conflict { target: t, owner } => {
            assert_eq!(*t, target);
            assert!(
                owner.contains("combat.damage"),
                "expected seam name in owner, got '{owner}'"
            );
        }
        other => panic!("expected HookError::Conflict, got {other:?}"),
    }

    // Scripted hook also returns HookError::Conflict naming the seam.
    let serr = host
        .hook_scripted(
            "bad_lua",
            target,
            0,
            four_ints(),
            Arc::new(|args, orig| orig(args)),
        )
        .expect_err("reserved seam target must refuse scripted hook");
    assert!(matches!(serr, HookError::Conflict { .. }), "{serr:?}");
    assert!(serr.to_string().contains("combat.damage"), "{serr}");

    // FFI `host_hook_install` returns ErrConflict.
    set_active(Some(Arc::clone(&host)));
    let mut orig: *const core::ffi::c_void = core::ptr::null();
    let mut handle = 0u64;
    let status = unsafe {
        ffi::host_hook_install(
            core::ptr::null_mut(),
            FablexStr::from_str("bad_native"),
            target,
            0xDEAD_BEEF as *const core::ffi::c_void,
            &mut orig,
            &mut handle,
        )
    };
    set_active(None);
    assert_eq!(status, FablexStatus::ErrConflict);

    // Unreserving clears the reservation cleanly.
    host.unreserve_seam_target(target);
    assert!(host.reserved_seam(target).is_none());
}

/// A game whose EXE holds one ID and whose DLL holds the others.
#[test]
fn ids_in_a_dll_resolve_at_the_address_of_the_dll() {
    const DLL: &str = "game-core.dll";
    let mut table: serde_json::Value = serde_json::from_str(sample_table_json()).unwrap();
    for (name, entry) in table["ids"].as_object_mut().unwrap() {
        if name != "player.apply_damage" {
            entry["module"] = DLL.into();
        }
    }
    table["module_builds"] = serde_json::json!({ DLL: { "ef".repeat(32): {
        "exe_version": "", "offsets": {}, "held": ["world.spawn_item"] } } });
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
    std::fs::write(
        dir.path().join(ID_TABLE_RELATIVE_PATH),
        serde_json::to_string(&table).unwrap(),
    )
    .unwrap();
    let game = sample_game(0, false, false);
    let mapped = game.builder.build_mapped();
    let base = 0x7FF7_2000_0000;
    let rva = |id: &str| {
        u64::from(
            game.expected
                .iter()
                .find(|(name, _)| *name == id)
                .unwrap()
                .1,
        )
    };
    let boot = || {
        AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: GameBuildInfo {
                    exe_sha256: Some("ab".repeat(32)),
                    ..GameBuildInfo::default()
                },
                image: Some((&mapped, DEFAULT_IMAGE_BASE)),
            },
            Box::new(UnsupportedBackend),
        )
        .0
    };

    let mut host = boot();
    let mut asked = Vec::new();
    let log = host.resolve_libraries(dir.path(), &mut |name| {
        asked.push(name.to_owned());
        Some(LibraryImage {
            image: mapped.clone(),
            base,
            sha256: "ef".repeat(32),
        })
    });
    assert_eq!(asked, [DLL]);
    assert!(
        log[0].contains("address library (game-core.dll)"),
        "{log:?}"
    );
    assert_eq!(
        host.resolve_id("player.apply_damage").unwrap(),
        DEFAULT_IMAGE_BASE + rva("player.apply_damage")
    );
    let get_health = base + rva("player.get_health");
    assert_eq!(host.resolve_id("player.get_health").unwrap(), get_health);
    assert!(host.is_held("world.spawn_item") && !host.is_held("player.get_health"));
    assert!(host.resolve_id("world.spawn_item").is_err());

    // Code of the DLL can be hooked, and the log says where it is.
    let place = host.place(get_health);
    let offset = rva("player.get_health");
    assert_eq!(place, format!("game-core.dll+{offset:#X}"));
    assert!(host.validate_target(get_health).is_ok());
    assert!(host.validate_target(0x10).is_err());

    // Without the DLL, only its IDs are missing.
    let mut host = boot();
    let log = host.resolve_libraries(dir.path(), &mut |_| None);
    assert!(log[0].contains("has not loaded game-core.dll"), "{log:?}");
    assert!(host.resolve_id("player.apply_damage").is_ok());
    let why = host.resolve_id("player.get_health").unwrap_err();
    assert!(why.contains("has not loaded game-core.dll"), "{why}");
    assert!(host.validate_target(get_health).is_err());
}

extern "C" fn game_price(_shop: u64, item: u64, _buying: u64, _d: u64) -> u64 {
    // The upper half of the register is whatever was there before.
    0xABCD_0000_0000_0000 | (item * 10)
}

/// The whole way: a table alone, a Lua mod, and a call by the game on two threads.
#[test]
fn a_table_alone_lets_a_mod_change_a_price() {
    use crate::value_feeds::ValueFeeds;
    use fablex_bridge_api::EngineBridge;
    let _lock = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let mut table = fablex_addrlib::MockWorld::table();
    let function = serde_json::json!({
        "kind": "function",
        "prototype": { "args": ["int", "int", "bool", "int"], "return": "int" },
        "signatures": [{ "kind": "string_ref", "string": "unused", "offset": 0 }]
    });
    table.ids.insert(
        "shop.price".to_owned(),
        serde_json::from_value(function).unwrap(),
    );
    table.pipelines = serde_json::from_value(serde_json::json!({
        "economy.price": [{ "function": "shop.price", "value": "return", "context": {
            "item_id": { "arg": 1, "as": "item" }, "is_buying": { "arg": 2 }
        } }],
        "combat.damage": [{ "function": "character.apply_damage", "value": { "arg": 1 } }]
    }))
    .unwrap();
    let target = game_price as *const () as usize;
    let mut found = resolution(true, &["character.apply_damage"]);
    found.resolved.insert(
        "shop.price".to_owned(),
        fablex_addrlib::Resolved {
            rva: fablex_addrlib::Rva(0),
            source: fablex_addrlib::ResolvedSource::Table,
        },
    );
    let backend = Arc::new(RecordingBackend::default());
    let host = AddressingHost::from_parts(
        Some(found),
        target as u64,
        GameBuildInfo::default(),
        Box::new(Arc::clone(&backend)),
    )
    .with_table(table);
    let host = Arc::new(host);

    let bridge = Arc::new(forzatech_bridge::ForzaTechBridge::new(
        forzatech_bridge::BridgeConfig::default(),
    ));
    let (mut feeds, lines) = ValueFeeds::prepare(&bridge, &host);
    let caps = bridge.capabilities();
    assert!(caps.has("pipeline.economy.price") && !caps.has("pipeline.combat.damage"));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains("no \"veto\""), "{lines:?}");
    assert!(lines[1].contains("know: is_buying, item_id"), "{lines:?}");
    assert!(lines[2].contains("combat.damage[0]' is off"), "{lines:?}");
    // The function is the seam's: a mod's own hook would hide changes from other mods.
    let taken = host.hook_scripted(
        "greedy",
        target as u64,
        0,
        four_ints(),
        Arc::new(|a, o| o(a)),
    );
    assert!(matches!(taken, Err(HookError::Conflict { .. })));

    let scripts = Arc::new(fablex_script::ScriptHost::new(
        fablex_script::ScriptHostOptions {
            engine_bridge: bridge as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
            config_override_dir: None,
        },
    ));
    scripts
        .load_inline_mod("sale", "scripts/main.lua", "", None, None)
        .unwrap();
    assert!(feeds.sync(&scripts).is_empty());
    assert!(!backend.enabled(target), "no mod wants a price yet");

    let run = |lua: &str| scripts.exec_in_mod("sale", "t.lua", lua).unwrap();
    run(r#"
        assert(fablex.has("pipeline.economy.price"))
        sale = fablex.pipeline("economy.price"):multiply(function(ev)
          if ev.is_buying and ev.item_id == "7" and ev.base_price == 70 then return 0.5 end
        end)
    "#);
    let lines = feeds.sync(&scripts);
    assert_eq!(lines[0].0, "info", "{lines:?}");
    assert!(feeds.sync(&scripts).is_empty(), "hooked once");
    assert!(backend.enabled(target));

    let ask = |item: u64, buying: u64| backend.call_four_ints(target, 0, item, buying, 0);
    let untouched = 0xABCD_0000_0000_0000u64;
    scripts.run_frame(0.016);
    assert_eq!(
        (ask(7, 1), ask(7, 0), ask(8, 1)),
        (35, untouched | 70, untouched | 80)
    );
    // The game may ask on a thread of its own.
    let other = std::thread::scope(|s| s.spawn(|| ask(7, 1)).join().unwrap());
    assert_eq!(other, 35);
    // Without the mod's handler the hook stays and does nothing.
    run("sale.remove()");
    assert_eq!(ask(7, 1), untouched | 70);
    drop(scripts);
    assert_eq!(ask(7, 1), untouched | 70);
}
