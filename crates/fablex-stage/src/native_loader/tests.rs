use super::*;

#[cfg(test)]
mod interop_tests {
    //! Native ↔ Lua-side interop through the real host API table (ABI 0.2 fields).

    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexBytes, FablexStatus, FablexStr};
    use fablex_bridge_api::CapabilitySet;
    use fablex_script::{EventBus, InteropRegistry, ProviderKind};
    use fablex_sdk::CoSaveStore;
    use serde_json::json;

    use super::{NativeHostContext, NativePluginManager};

    static NATIVE_CALLS: AtomicUsize = AtomicUsize::new(0);

    /// Native provider: echoes `{"method": m, "args": args}`.
    unsafe extern "C" fn echo_invoke(
        _ctx: *mut c_void,
        method: FablexStr,
        args_json: FablexStr,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus {
        NATIVE_CALLS.fetch_add(1, Ordering::SeqCst);
        let method = unsafe { method.as_str() }.unwrap_or("");
        let args: serde_json::Value =
            serde_json::from_str(unsafe { args_json.as_str() }.unwrap_or("null"))
                .unwrap_or_default();
        let out = json!({ "method": method, "args": args }).to_string();
        unsafe { super::copy_bytes_two_call(out.as_bytes(), out_buf, buf_cap, out_len) }
    }

    fn manager() -> (NativePluginManager, Arc<InteropRegistry>) {
        let interop = Arc::new(InteropRegistry::new());
        interop.set_capabilities(&CapabilitySet::new());
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(Default::default())),
            domain_available: [false; 6],
            interop: Arc::clone(&interop),
            leases: Arc::new(fablex_bridge_api::LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(fablex_scene::PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        (mgr, interop)
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_and_lua_side_providers_call_each_other_through_the_host_table() {
        let (mgr, interop) = manager();
        let api = mgr.host_api.as_deref().expect("host api");
        let provide = api.provide_interface.expect("provide_interface");
        let call = api.call_interface.expect("call_interface");
        let s = FablexStr::from_str;

        // Outside on_register, provide is refused.
        let st = unsafe {
            provide(
                api.host_ctx,
                s("nat_mod"),
                s("bodies"),
                s("1.2.0"),
                Some(echo_invoke),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        assert_eq!(st, FablexStatus::ErrPermissionDenied);

        mgr.set_loading(Some("nat_mod"));
        let st = unsafe {
            provide(
                api.host_ctx,
                s("nat_mod"),
                s("bodies"),
                s("1.2.0"),
                Some(echo_invoke),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        mgr.set_loading(None);
        assert_eq!(st, FablexStatus::Ok);

        // A Lua mod calls the native provider (the path fablex.interop.call takes).
        let got = interop
            .call(
                "lua_mod",
                ProviderKind::Lua,
                "nat_mod/bodies",
                Some("^1.1"),
                "list",
                &json!({ "n": 1 }),
            )
            .expect("lua -> native call");
        assert_eq!(got, json!({ "method": "list", "args": { "n": 1 } }));
        assert!(interop
            .call(
                "lua_mod",
                ProviderKind::Lua,
                "nat_mod/bodies",
                Some("^2"),
                "list",
                &json!(null)
            )
            .is_err());

        // A Lua-side provider, called from native with a too-small first buffer.
        let lua_calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&lua_calls);
        interop
            .provide(
                "lua_mod",
                "stats",
                "1.0.0",
                ProviderKind::Lua,
                vec!["get".to_owned()],
                Arc::new(move |_m: &str, args: &serde_json::Value| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "echo": args, "pad": "x".repeat(64) }))
                }),
                0,
            )
            .expect("lua provide");
        let mut small = [0u8; 8];
        let mut len = 0usize;
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("get"),
                s("{\"k\":2}"),
                small.as_mut_ptr(),
                small.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::ErrBufferTooSmall);
        let mut buf = vec![0u8; len];
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("get"),
                s("{\"k\":2}"),
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let v: serde_json::Value = serde_json::from_slice(&buf[..len]).expect("json");
        assert_eq!(v["echo"], json!({ "k": 2 }));
        assert_eq!(
            lua_calls.load(Ordering::SeqCst),
            1,
            "provider runs once per two-call"
        );

        // Unknown method on a declared method list.
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("nope"),
                s("null"),
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::ErrNotFound);

        // Capabilities.
        let has = api.has_capability.expect("has_capability");
        assert!(unsafe { has(api.host_ctx, s("core.interop")) });
        assert!(!unsafe { has(api.host_ctx, s("bodies.assign")) });

        // Unload removes the native interface.
        mgr.detach_mod_interfaces("nat_mod");
        assert!(interop
            .call(
                "lua_mod",
                ProviderKind::Lua,
                "nat_mod/bodies",
                None,
                "list",
                &json!(null)
            )
            .is_err());
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_combined_budget_refuses_global_and_actor_growth() {
        let (mgr, _) = manager();
        let store = &mgr.host_ctx.as_ref().unwrap().cosave;
        store.lock().unwrap().set_mod_total_limit(13);
        store.lock().unwrap().set_journal_enabled(true);
        // SAFETY: the manager owns the host table and remains alive through these calls.
        let api = unsafe { fablex_sdk::HostApi::from_raw(mgr.host_api_for_tests()) }.unwrap();
        let scoped = api.cosave_for("nat_mod").unwrap();
        scoped.set("x", b"a").unwrap(); // 10 bytes with namespace
        let actor = scoped.actor(77).unwrap();
        actor.set("y", b"ab").unwrap();
        let before = store.lock().unwrap().clone();
        assert_eq!(before.journal().len(), 2);
        for e in [
            scoped.set("x", b"ab").unwrap_err(),
            actor.set("y", b"abc").unwrap_err(),
        ] {
            assert_eq!(e.to_status(), FablexStatus::ErrQuotaExceeded);
        }
        // The SDK checks large global writes locally. Call both ABI slots directly
        // to verify the host status when the value and combined limits overlap.
        let raw = mgr.host_api_for_tests();
        let large = vec![0; fablex_sdk::MAX_COSAVE_VALUE_BYTES + 1];
        let bytes = FablexBytes::from_slice(&large);
        let id = FablexStr::from_str("nat_mod");
        // SAFETY: the manager and byte slice outlive both synchronous host calls.
        let statuses = unsafe {
            [
                raw.cosave_set.unwrap()(raw.host_ctx, id, FablexStr::from_str("x"), bytes),
                raw.cosave_actor_set.unwrap()(
                    raw.host_ctx,
                    id,
                    77,
                    FablexStr::from_str("y"),
                    bytes,
                ),
            ]
        };
        assert_eq!(statuses, [FablexStatus::ErrQuotaExceeded; 2]);
        assert_eq!(scoped.get("x").unwrap().as_deref(), Some(b"a".as_slice()));
        assert_eq!(actor.get("y").unwrap().as_deref(), Some(b"ab".as_slice()));
        let store = store.lock().unwrap();
        assert_eq!(store.mod_total_bytes("nat_mod"), 13);
        assert_eq!(
            *store, before,
            "a refused write changed data, usage or journal"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_per_actor_cosave_round_trip() {
        let (mgr, _interop) = manager();
        let api = mgr.host_api.as_deref().expect("host api");
        let s = FablexStr::from_str;
        let set = api.cosave_actor_set.expect("set");
        let get = api.cosave_actor_get.expect("get");
        let del = api.cosave_actor_delete.expect("delete");
        let value = b"calm";
        let st = unsafe {
            set(
                api.host_ctx,
                s("nat_mod"),
                77,
                s("mood"),
                FablexBytes {
                    ptr: value.as_ptr(),
                    len: value.len(),
                },
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let mut buf = [0u8; 16];
        let mut len = 0usize;
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::Ok
        );
        assert_eq!(&buf[..len], value);
        // Other mods and other actors see nothing.
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("other_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    78,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
        // Actor 0 is invalid.
        assert_ne!(
            unsafe {
                set(
                    api.host_ctx,
                    s("nat_mod"),
                    0,
                    s("mood"),
                    FablexBytes {
                        ptr: value.as_ptr(),
                        len: value.len(),
                    },
                )
            },
            FablexStatus::Ok
        );
        assert_eq!(
            unsafe { del(api.host_ctx, s("nat_mod"), 77, s("mood")) },
            FablexStatus::Ok
        );
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
    }
}

#[cfg(test)]
mod config_merge_tests {
    use super::merged_config_toml;

    #[test]
    fn defaults_and_player_overrides_merge_for_native_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("m");
        let cfg = tmp.path().join("_config");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            mod_dir.join("config.defaults.toml"),
            "a = 1\n[s]\nb = 2\nc = 3\n",
        )
        .unwrap();

        let only_defaults = merged_config_toml(Some(&mod_dir), &cfg, "my_mod").unwrap();
        let v: toml::Value = toml::from_str(&only_defaults).unwrap();
        assert_eq!(v["a"].as_integer(), Some(1));

        std::fs::write(cfg.join("my_mod.toml"), "[s]\nc = 30\n").unwrap();
        let merged: toml::Value =
            toml::from_str(&merged_config_toml(Some(&mod_dir), &cfg, "my_mod").unwrap()).unwrap();
        assert_eq!(merged["s"]["b"].as_integer(), Some(2));
        assert_eq!(merged["s"]["c"].as_integer(), Some(30));

        assert_eq!(merged_config_toml(None, &cfg, "nothing"), None);
        assert_eq!(
            merged_config_toml(None, &cfg, "my_mod").as_deref(),
            Some("[s]\nc = 30\n"),
            "without a defaults file the override is passed through unchanged"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn failing_native_plugin_is_suspended_then_quarantined_and_its_detour_is_removed() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::collections::BTreeMap;
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        use fablex_abi::{FablexPluginVTable, FablexStatus};
        use fablex_addrlib::Addressing as _;
        use fablex_bridge_api::{GameBuildInfo, LeaseService};
        use fablex_scene::PipelineRegistry;
        use fablex_script::{EventBus, InteropRegistry, SupervisorPolicy, SupervisorState};
        use fablex_sdk::CoSaveStore;

        use crate::addressing::{set_active, AddressingHost, HookBackend};
        use crate::native_loader::{NativeHostContext, NativePluginManager};
        use crate::notices::NoticeQueue;

        struct TestHookBackend;
        impl HookBackend for TestHookBackend {
            fn create(&self, target: usize, _detour: usize) -> Result<usize, String> {
                Ok(target)
            }
            fn enable(&self, _target: usize) -> Result<(), String> {
                Ok(())
            }
            fn disable(&self, _target: usize) -> Result<(), String> {
                Ok(())
            }
        }

        static TICK_CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn failing_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
            TICK_CALLS.fetch_add(1, Ordering::AcqRel);
            FablexStatus::ErrInternal
        }

        // Install a mock addressing host and a native hook owned by `bad_native`.
        let addr_host = Arc::new(AddressingHost::from_parts(
            None,
            0x1_4000_0000,
            GameBuildInfo::default(),
            Box::new(TestHookBackend),
        ));
        let target_addr: u64 = 0x1_4000_1234;
        addr_host
            .hook_native("bad_native", target_addr, 0xDEAD_BEEF)
            .expect("install native detour");
        assert_eq!(addr_host.active_hooks().len(), 1);
        set_active(Some(Arc::clone(&addr_host)));

        let notices = Arc::new(NoticeQueue::new());
        let mut mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(BTreeMap::new())),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        let shared_states = mgr.supervisor_states_handle();
        mgr.set_notices(Arc::clone(&notices));
        mgr.set_supervisor_policy(SupervisorPolicy {
            window_frames: 600,
            strikes_to_suspend: 3,
            suspend_frames: 2,
            max_suspensions: 1,
            forgive_frames: 36_000,
        });

        let mut vtable = FablexPluginVTable::empty();
        vtable.on_tick = Some(failing_tick);
        TICK_CALLS.store(0, Ordering::Release);
        mgr.register_in_memory_plugin_for_tests("bad_native", vtable);
        assert_eq!(
            shared_states.lock().unwrap().get("bad_native").copied(),
            Some(SupervisorState::Running)
        );

        // Frames 1..=3: 3 strikes -> Suspended until frame 5.
        for f in 1..=3 {
            mgr.tick_all_at_frame(f, 1.0 / 60.0);
        }
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 3);
        assert_eq!(
            mgr.plugin_supervisor_state("bad_native"),
            Some(SupervisorState::Suspended { until_frame: 5 })
        );
        assert_eq!(
            shared_states.lock().unwrap().get("bad_native").copied(),
            Some(SupervisorState::Suspended { until_frame: 5 })
        );

        // Frame 4: skipped while suspended.
        mgr.tick_all_at_frame(4, 1.0 / 60.0);
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 3);

        // Frames 5..=7: resumes on frame 5, fails 3 more times -> Quarantined on frame 7.
        for f in 5..=7 {
            mgr.tick_all_at_frame(f, 1.0 / 60.0);
        }
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 6);
        assert_eq!(
            mgr.plugin_supervisor_state("bad_native"),
            Some(SupervisorState::Quarantined)
        );
        assert_eq!(
            shared_states.lock().unwrap().get("bad_native").copied(),
            Some(SupervisorState::Quarantined)
        );
        // Detour must be gone from AddressingHost and subsequent ticks must never call it again.
        assert!(
            addr_host.active_hooks().is_empty(),
            "quarantined native plugin detour must be removed"
        );
        mgr.tick_all_at_frame(8, 1.0 / 60.0);
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 6);
        assert!(
            notices
                .history()
                .iter()
                .any(|n| n.code == "FX-W430" && n.mod_id.as_deref() == Some("bad_native")),
            "expected FX-W430 suspension notice: {:?}",
            notices.history()
        );
        assert!(
            notices
                .history()
                .iter()
                .any(|n| n.code == "FX-I430" && n.mod_id.as_deref() == Some("bad_native")),
            "expected FX-I430 resume notice: {:?}",
            notices.history()
        );
        set_active(None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn host_actuate_round_trips_through_sdk_host_api() {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use fablex_bridge_api::{EngineBridge, LeaseService, MockEngineBridge};
        use fablex_scene::PipelineRegistry;
        use fablex_script::{ScriptHost, ScriptHostOptions};
        use fablex_sdk::{CoSaveStore, HostApi};

        use super::{NativeHostContext, NativePluginManager};

        let bridge = Arc::new(MockEngineBridge::new().with_mock_actuators());
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::clone(&cosave),
            config_override_dir: None,
        }));
        let sh = Arc::clone(&script_host);
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::clone(script_host.event_bus()),
            cosave: Arc::clone(&cosave),
            merged_configs: Arc::new(Mutex::new(BTreeMap::new())),
            domain_available: [false; 6],
            interop: Arc::clone(script_host.interop()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: Some(Arc::new(move |m, n, a| sh.actuate(m, n, a))),
        });

        let api_ptr: *const fablex_abi::FablexHostApi = mgr.host_api_for_tests();
        let sdk = unsafe { HostApi::from_raw(api_ptr) }
            .expect("valid host api")
            .with_mod_id("native_hero")
            .expect("valid mod id");
        let raw_json = sdk
            .actuate(
                "AdjustGold",
                r#"{"amount": 100, "reason": "native_hero:loot"}"#,
            )
            .expect("actuate AdjustGold");
        let parsed: serde_json::Value = serde_json::from_str(&raw_json).expect("outcome JSON");
        assert_eq!(parsed["status"], "accepted");
        assert_eq!(parsed["persistence"], "vanilla_state");
        assert_eq!(parsed["result"]["applied"], 100);
    }

    #[test]
    fn load_plugin_library_error_names_missing_pe64_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let dll = tmp.path().join("broken_280.dll");
        std::fs::write(
            &dll,
            fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "missing_runtime_dep_280.dll",
            ]),
        )
        .unwrap();
        let err = super::load_plugin_library(&dll).unwrap_err();
        assert!(
            err.contains("missing_runtime_dep_280.dll"),
            "runtime load error should name missing DLL: {err}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_plugin_loads_helper_dll_from_own_folder_regardless_of_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin_dir = tmp.path().join("mod_with_helper").join("plugins");
        let other_cwd = tmp.path().join("unrelated_cwd");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&other_cwd).unwrap();

        let helper_rs = tmp.path().join("fablex_test_helper_279.rs");
        let plugin_rs = tmp.path().join("fablex_test_plugin_279.rs");
        std::fs::write(
            &helper_rs,
            "#[no_mangle]\npub extern \"C\" fn helper_add_279(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        std::fs::write(
            &plugin_rs,
            "#[link(name = \"fablex_test_helper_279.dll\")]\n\
             extern \"C\" { fn helper_add_279(a: i32, b: i32) -> i32; }\n\
             #[no_mangle]\n\
             pub extern \"C\" fn call_helper_279() -> i32 { unsafe { helper_add_279(19, 23) } }\n",
        )
        .unwrap();

        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let helper_dll = plugin_dir.join("fablex_test_helper_279.dll");
        let plugin_dll = plugin_dir.join("fablex_test_plugin_279.dll");

        let out_helper = std::process::Command::new(&rustc)
            .args(["--crate-type=cdylib", "-o"])
            .arg(&helper_dll)
            .arg(&helper_rs)
            .output()
            .expect("invoke rustc for helper DLL");
        assert!(
            out_helper.status.success(),
            "rustc helper failed: {}",
            String::from_utf8_lossy(&out_helper.stderr)
        );

        let out_plugin = std::process::Command::new(&rustc)
            .args(["--crate-type=cdylib", "-L"])
            .arg(&plugin_dir)
            .arg("-o")
            .arg(&plugin_dll)
            .arg(&plugin_rs)
            .output()
            .expect("invoke rustc for plugin DLL");
        assert!(
            out_plugin.status.success(),
            "rustc plugin failed: {}",
            String::from_utf8_lossy(&out_plugin.stderr)
        );

        // Even with CWD elsewhere (never the plugin folder), `load_plugin_library` must find
        // `fablex_test_helper_279.dll` via `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`.
        let prev_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&other_cwd).unwrap();
        let load_res = super::load_plugin_library(&plugin_dll);
        let _ = std::env::set_current_dir(&prev_cwd);

        let lib = load_res.expect("plugin with sibling helper DLL must load from plugin folder");
        unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn() -> i32> = lib
                .get(b"call_helper_279\0")
                .expect("export call_helper_279");
            assert_eq!(sym(), 42);
        }
        drop(lib);

        // Copy the plugin into a separate folder WITHOUT the helper DLL: loading must fail
        // with Win32 error 126 and name `fablex_test_helper_279.dll` (`#280`).
        let isolated_dir = tmp.path().join("mod_missing_helper").join("plugins");
        std::fs::create_dir_all(&isolated_dir).unwrap();
        let isolated_plugin = isolated_dir.join("fablex_test_plugin_279.dll");
        std::fs::copy(&plugin_dll, &isolated_plugin).unwrap();
        let missing_err = super::load_plugin_library(&isolated_plugin).unwrap_err();
        assert!(
            missing_err.contains("fablex_test_helper_279.dll"),
            "missing helper error must name the helper DLL: {missing_err}"
        );
    }

    #[test]
    fn uninitialized_plugin_vtable_header_is_rejected() {
        use fablex_abi::FablexPluginVTable;
        let uninit = FablexPluginVTable::uninitialized_header();
        let err = super::validate_plugin_vtable_header("forgot_out_vtable", &uninit).unwrap_err();
        assert!(err.contains("struct_size 0 is too small"), "{err}");

        let valid = FablexPluginVTable::empty();
        assert!(super::validate_plugin_vtable_header("ok_plugin", &valid).is_ok());
    }

    #[test]
    fn a_plugin_that_names_another_mod_is_refused() {
        let err = super::validate_plugin_mod_id("my_mod", Some("my-mod")).unwrap_err();
        assert!(
            err.contains("'my-mod'") && err.contains("'my_mod'"),
            "{err}"
        );
        assert!(super::validate_plugin_mod_id("my_mod", Some("my_mod")).is_ok());
        assert!(super::validate_plugin_mod_id("my_mod", Some("")).is_ok());
        assert!(super::validate_plugin_mod_id("my_mod", None).is_ok());
    }

    #[test]
    fn guarded_calls_return_null_callback_status_when_callback_is_none() {
        let mod_id = std::ffi::CString::new("test_mod").unwrap();
        assert_eq!(
            super::call_ptr1_guarded(&mod_id, c"on_world_ready", None, std::ptr::null_mut()),
            super::NULL_CALLBACK_STATUS
        );
        assert_eq!(
            super::call_ptr2_guarded(
                &mod_id,
                c"on_register",
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            super::NULL_CALLBACK_STATUS
        );
        assert_eq!(
            super::call_tick_guarded(&mod_id, c"on_tick", None, std::ptr::null_mut(), 0.016),
            super::NULL_CALLBACK_STATUS
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn host_api_catches_panics_and_enforces_frame_thread_affinity() {
        use fablex_abi::{FablexHostApi, FablexLogLevel, FablexStatus, FablexStr};
        use fablex_bridge_api::LeaseService;
        use fablex_scene::PipelineRegistry;
        use fablex_script::{EventBus, InteropRegistry};
        use fablex_sdk::CoSaveStore;
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use super::{NativeHostContext, NativePluginManager};

        let mut configs = BTreeMap::new();
        configs.insert("worker_mod".to_owned(), "rate = 5\n".to_owned());
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(configs)),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: Some(Arc::new(|_, _, _| panic!("simulated actuator panic"))),
        });
        let api: FablexHostApi = *mgr.host_api_for_tests();
        let s = FablexStr::from_str;

        // 1. Panicking actuator on the frame thread is caught and converted to ErrInternal.
        let mut len = 0usize;
        let panic_st = unsafe {
            (api.actuate.unwrap())(
                api.host_ctx,
                s("worker_mod"),
                s("AdjustGold"),
                s("{}"),
                core::ptr::null_mut(),
                0,
                &mut len,
            )
        };
        assert_eq!(panic_st, FablexStatus::ErrInternal);

        // 2. Off-thread calls: thread-safe functions succeed, frame-thread-only functions return ErrConflict.
        let api_copy = api;
        let raw_ctx = api_copy.host_ctx as usize;
        std::thread::spawn(move || {
            let ctx = raw_ctx as *mut core::ffi::c_void;
            // Thread-safe: log, get_config_toml, query_domain, has_capability, query_interface, get_build_info.
            assert_eq!(
                unsafe {
                    (api_copy.log.unwrap())(ctx, s("worker_mod"), FablexLogLevel::Info, s("hi"))
                },
                FablexStatus::Ok
            );
            let mut cfg_len = 0usize;
            assert_eq!(
                unsafe {
                    (api_copy.get_config_toml.unwrap())(
                        ctx,
                        s("worker_mod"),
                        core::ptr::null_mut(),
                        0,
                        &mut cfg_len,
                    )
                },
                FablexStatus::ErrBufferTooSmall
            );
            assert!(cfg_len > 0);
            assert!(unsafe { (api_copy.query_domain.unwrap())(ctx, 1, 1) }.is_null());
            let _ = unsafe { (api_copy.has_capability.unwrap())(ctx, s("core.interop")) };
            assert!(unsafe { (api_copy.query_interface.unwrap())(ctx, s("a/b"), s("")) }.is_null());
            let mut bi_len = 0usize;
            assert_eq!(
                unsafe {
                    (api_copy.get_build_info.unwrap())(ctx, core::ptr::null_mut(), 0, &mut bi_len)
                },
                FablexStatus::ErrBufferTooSmall
            );

            // Frame-thread-only calls must fail closed with ErrConflict off-thread.
            assert_eq!(
                unsafe { (api_copy.emit_event.unwrap())(ctx, s("worker_mod"), s("t"), s("{}")) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe {
                    (api_copy.cosave_get.unwrap())(
                        ctx,
                        s("worker_mod"),
                        s("k"),
                        core::ptr::null_mut(),
                        0,
                        &mut cfg_len,
                    )
                },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.lease_release.unwrap())(ctx, s("worker_mod"), 1) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.morph_clear.unwrap())(ctx, s("worker_mod"), 1, s("")) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.pipeline_remove.unwrap())(ctx, s("worker_mod"), 1) },
                FablexStatus::ErrConflict
            );
        })
        .join()
        .expect("worker thread must not panic");
    }

    #[test]
    fn additive_host_api_frame_tasks_wildcard_events_content_and_contracts() {
        use fablex_bridge_api::LeaseService;
        use fablex_scene::{ContentKind, ContentRecord, ContentRegistry, PipelineRegistry};
        use fablex_script::interop::GatherRule;
        use fablex_script::{EventBus, InteropRegistry, ProviderKind};
        use fablex_sdk::{CoSaveStore, HostApi};
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use super::{NativeHostContext, NativePluginManager};

        let mut content = ContentRegistry::default();
        let mut ext = BTreeMap::new();
        ext.insert("stats/damage".to_owned(), serde_json::json!(25));
        content.insert_record(ContentRecord {
            id: "forge:iron_blade".to_owned(),
            kind: ContentKind::Item,
            mod_id: "forge".to_owned(),
            template: "game:iron_sword".to_owned(),
            name: Some("Iron Blade".to_owned()),
            assets: BTreeMap::new(),
            ext,
            ext_set_by: BTreeMap::new(),
            source: None,
        });

        let interop = Arc::new(InteropRegistry::new());
        interop
            .provide_contract(
                "econ_mod",
                "contract.tax_bonus",
                Some(GatherRule::Sum),
                ProviderKind::Native,
                Arc::new(|_q| Ok(serde_json::json!(15.0))),
            )
            .unwrap();

        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(BTreeMap::new())),
            domain_available: [false; 6],
            overlay: Arc::default(),
            interop: Arc::clone(&interop),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            interop_state: crate::native_interop::NativeInteropState::default()
                .with_content(Arc::new(content)),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        let raw_api = *mgr.host_api_for_tests();
        let host = unsafe { HostApi::from_raw_for_mod(&raw_api, "test_mod") }.unwrap();

        // 1. Wildcard `*` subscription must receive the actual emitted topic, and RAII guard unsubscribes.
        let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let seen_cb = Arc::clone(&seen);
        {
            let _guard = host
                .subscribe_event_scoped("*", move |topic, payload| {
                    seen_cb
                        .lock()
                        .unwrap()
                        .push((topic.to_owned(), payload.to_owned()));
                })
                .unwrap();
            host.emit_event("quest.started", &serde_json::json!({"id": 1}))
                .unwrap();
            assert_eq!(seen.lock().unwrap().len(), 1);
            assert_eq!(seen.lock().unwrap()[0].0, "quest.started");
        }
        // Guard dropped -> unsubscribed; further events must not deliver.
        host.emit_event("quest.completed", &serde_json::json!({"id": 1}))
            .unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);

        // 2. Background thread marshals work onto the active frame thread via run_on_frame_thread.
        let frame_tid = std::thread::current().id();
        let ran_on = Arc::new(Mutex::new(None));
        let ran_on_bg = Arc::clone(&ran_on);
        let kept = host.keep().unwrap();
        std::thread::spawn(move || {
            kept.run_on_frame_thread(move || {
                *ran_on_bg.lock().unwrap() = Some(std::thread::current().id());
            })
            .unwrap();
        })
        .join()
        .unwrap();
        assert_eq!(*ran_on.lock().unwrap(), None);
        mgr.tick_all(0.016);
        assert_eq!(*ran_on.lock().unwrap(), Some(frame_tid));

        // 3. Content & contract queries work through HostApi.
        let rec_json = host.content_get_json("forge:iron_blade").unwrap().unwrap();
        let rec: serde_json::Value = serde_json::from_str(&rec_json).unwrap();
        assert_eq!(rec["name"], "Iron Blade");
        assert_eq!(rec["ext"]["stats/damage"], 25);
        assert_eq!(
            host.content_list_ids(Some("item"), Some("forge"), Some("stats/damage"))
                .unwrap(),
            vec!["forge:iron_blade".to_owned()]
        );
        assert!(host
            .content_list_ids(Some("item"), Some("other"), None)
            .unwrap()
            .is_empty());

        let answer = host
            .contract_ask_json("contract.tax_bonus", "{}", None)
            .unwrap();
        assert_eq!(serde_json::from_str::<f64>(&answer).unwrap(), 15.0);
        let list_json = host.contract_list_json().unwrap();
        let list: serde_json::Value = serde_json::from_str(&list_json).unwrap();
        assert_eq!(list[0]["name"], "contract.tax_bonus");
        assert_eq!(list[0]["gather"], "sum");
    }
}

/// A mod that ships a native plugin and Lua scripts under one mod ID.
#[cfg(test)]
mod plugin_and_scripts_tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_addrlib::Addressing;
    use fablex_bridge_api::{
        EngineBridge, GameBuildInfo, HookContext, HookPoint, MockEngineBridge,
    };
    use fablex_scene::{ModManifest, ResolvedMod};
    use fablex_script::{ScriptHost, ScriptHostOptions};
    use fablex_sdk::{CoSaveStore, HostApi, LeaseEvent, LeaseSpec};
    use serde_json::json;

    use super::{NativeHostContext, NativePluginManager};
    use crate::addressing::{set_active, AddressingHost, HookBackend};

    const MOD: &str = "editor";

    struct TestHookBackend;
    impl HookBackend for TestHookBackend {
        fn create(&self, target: usize, _detour: usize) -> Result<usize, String> {
            Ok(target)
        }
        fn enable(&self, _target: usize) -> Result<(), String> {
            Ok(())
        }
        fn disable(&self, _target: usize) -> Result<(), String> {
            Ok(())
        }
    }

    fn resolved_mod(dir: &std::path::Path, lua: &str) -> ResolvedMod {
        let mod_dir = dir.join(MOD);
        std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        std::fs::write(mod_dir.join("scripts/main.lua"), lua).unwrap();
        let manifest = json!({
            "schema_version": 1,
            "mod_id": MOD,
            "name": "Editor",
            "version": "1.0.0",
            "abi_version": format!(
                "{}.{}",
                fablex_abi::FABLEX_ABI_MAJOR,
                fablex_abi::FABLEX_ABI_MINOR
            ),
        });
        ResolvedMod {
            mod_id: MOD.to_owned(),
            priority: 0,
            manifest: ModManifest::from_json_value(manifest, Some(MOD), None).unwrap(),
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        }
    }

    /// Starting, reloading or losing one part of a mod must not undo what the other part
    /// registered.
    #[test]
    #[allow(unsafe_code)]
    fn each_part_of_a_mod_only_cleans_up_its_own_registrations() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let bridge = Arc::new(MockEngineBridge::new());
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        let scripts = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: bridge as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::clone(&cosave),
            config_override_dir: None,
        }));
        let hooks = Arc::new(AddressingHost::from_parts(
            None,
            0x1_4000_0000,
            GameBuildInfo::default(),
            Box::new(TestHookBackend),
        ));
        scripts.set_addressing(Some(Arc::clone(&hooks) as Arc<dyn Addressing>));
        set_active(Some(Arc::clone(&hooks)));
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::clone(scripts.event_bus()),
            cosave,
            merged_configs: Arc::new(Mutex::new(BTreeMap::new())),
            domain_available: [false; 6],
            interop: Arc::clone(scripts.interop()),
            leases: Arc::clone(scripts.leases()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::clone(scripts.pipelines()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });

        // What a plugin does in `on_register`, before any script runs.
        // SAFETY: the manager owns the host table and outlives `api`.
        let api = unsafe { HostApi::from_raw(mgr.host_api_for_tests()) }
            .unwrap()
            .with_mod_id(MOD)
            .unwrap();
        let native_events = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&native_events);
        api.subscribe_event("editor.ping", move |_, _| {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        api.pipeline_constant_add("economy.price", 5.0).unwrap();
        let _camera = api
            .lease_acquire(&LeaseSpec::world("camera"), None::<fn(&LeaseEvent)>)
            .unwrap();
        hooks.hook_native(MOD, 0x1_4000_7770, 0xDEAD_BEEF).unwrap();

        let price = || {
            scripts
                .pipelines()
                .evaluate("economy.price", 100.0, &HookContext::new(HookPoint::Tick))
                .value
        };
        let held = || {
            let mut kinds: Vec<String> = scripts
                .leases()
                .all()
                .into_iter()
                .map(|l| l.key.kind)
                .collect();
            kinds.sort();
            kinds
        };
        let ping = || scripts.event_bus().emit("editor.ping", &json!({})).unwrap();

        let lua = r#"
            fablex.events.on("editor.ping", function() end)
            fablex.pipeline("economy.price"):constant("add", 20)
            fablex.leases.acquire{ kind = "input" }
        "#;
        scripts.load_resolved_mods(&[resolved_mod(tmp.path(), lua)], None);
        let problems = scripts.diagnostics_batch(0).entries;
        assert!(
            problems.is_empty(),
            "the script itself failed: {problems:?}"
        );
        for when in ["start", "reload"] {
            assert_eq!(ping(), 2, "event subscriptions after the scripts' {when}");
            assert_eq!(price(), 125.0, "pipeline entries after the scripts' {when}");
            assert_eq!(
                held(),
                ["camera", "input"],
                "leases after the scripts' {when}"
            );
            assert_eq!(
                hooks.active_hooks().len(),
                1,
                "hooks after the scripts' {when}"
            );
            if when == "start" {
                scripts.reload_mod(MOD).unwrap();
            }
        }
        assert_eq!(native_events.load(Ordering::SeqCst), 2);

        // The plugin goes away (unload or quarantine): the scripts keep theirs.
        mgr.detach_mod_subscriptions(MOD);
        crate::addressing::unhook_mod(MOD);
        assert_eq!(ping(), 1);
        assert_eq!(native_events.load(Ordering::SeqCst), 2);
        assert_eq!(price(), 120.0);
        assert_eq!(held(), ["input"]);
        assert!(hooks.active_hooks().is_empty());

        // And the scripts still clean up after themselves.
        scripts.unload_mod(MOD);
        assert_eq!(ping(), 0);
        assert_eq!(price(), 100.0);
        assert!(held().is_empty());
        set_active(None);
    }
}

/// Calls from a plugin into FableExt, and when FableExt may call the plugin.
#[cfg(test)]
mod plugin_calls_tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexHostApi, FablexPluginVTable, FablexStatus, FablexStr};
    use fablex_bridge_api::{
        ActuatorOutcome, HookContext, HookPoint, MockEngineBridge, OverlayUiRegistry,
        PersistenceClass,
    };
    use fablex_script::interop::GatherRule;
    use fablex_script::{InteropError, ProviderKind, ScriptHost, ScriptHostOptions};
    use fablex_sdk::{
        CoSaveStore, HostApi, InputDevices, LeaseEvent, LeaseSpec, MorphOptions, PipelineDecision,
        PipelinePhase,
    };
    use serde_json::json;

    use super::{NativeHostContext, NativePluginManager};

    const MOD: &str = "editor";

    struct Fixture {
        scripts: Arc<ScriptHost>,
        mgr: NativePluginManager,
        /// Times the actuator ran.
        actuated: Arc<AtomicUsize>,
        overlay: Arc<OverlayUiRegistry>,
    }

    impl Fixture {
        fn new() -> Self {
            let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
            let scripts = Arc::new(ScriptHost::new(ScriptHostOptions {
                engine_bridge: Arc::new(MockEngineBridge::new()),
                multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
                cosave: Arc::clone(&cosave),
                config_override_dir: None,
            }));
            let actuated = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&actuated);
            let overlay = Arc::new(OverlayUiRegistry::default());
            let mgr = NativePluginManager::new(NativeHostContext {
                event_bus: Arc::clone(scripts.event_bus()),
                cosave,
                merged_configs: Arc::new(Mutex::new(BTreeMap::new())),
                domain_available: [false; 6],
                interop: Arc::clone(scripts.interop()),
                leases: Arc::clone(scripts.leases()),
                morphs: crate::native_morphs::test_morph_host(),
                pipelines: Arc::clone(scripts.pipelines()),
                interop_state: crate::native_interop::NativeInteropState::with_save_policy(
                    &scripts,
                ),
                pipeline_state: crate::native_pipelines::NativePipelineState::default(),
                actuator: Some(Arc::new(move |_, name, _| {
                    let nth = count.fetch_add(1, Ordering::SeqCst) + 1;
                    ActuatorOutcome::unavailable(
                        PersistenceClass::Ephemeral,
                        format!("{name} {nth}"),
                    )
                })),
                overlay: Arc::clone(&overlay),
            });
            Self {
                scripts,
                mgr,
                actuated,
                overlay,
            }
        }

        #[allow(unsafe_code)]
        fn api(&self) -> HostApi<'_> {
            // SAFETY: the manager owns the host table and outlives the borrow.
            unsafe { HostApi::from_raw(self.mgr.host_api_for_tests()) }
                .unwrap()
                .with_mod_id(MOD)
                .unwrap()
        }
    }

    /// `actuate` with a buffer of `cap` bytes: the status, and the text or the size it needs.
    #[allow(unsafe_code)]
    fn actuate(api: &FablexHostApi, args: &str, cap: usize) -> (FablexStatus, usize, String) {
        let mut buf = vec![0u8; cap];
        let mut len = 0usize;
        let out = if cap == 0 {
            core::ptr::null_mut()
        } else {
            buf.as_mut_ptr()
        };
        let s = FablexStr::from_str;
        // SAFETY: valid strings and an output buffer of `cap` bytes.
        let status = unsafe {
            (api.actuate.unwrap())(
                api.host_ctx,
                s(MOD),
                s("AdjustGold"),
                s(args),
                out,
                cap,
                &mut len,
            )
        };
        buf.truncate(if status == FablexStatus::Ok { len } else { 0 });
        (status, len, String::from_utf8(buf).unwrap())
    }

    /// Asking for the size of the answer first must not give the player the gold twice.
    #[test]
    fn an_actuator_runs_once_for_a_size_query_and_its_read() {
        let f = Fixture::new();
        f.api().actuate("AdjustGold", r#"{"amount":100}"#).unwrap();
        assert_eq!(f.actuated.load(Ordering::SeqCst), 1);
        f.api().actuate("AdjustGold", r#"{"amount":100}"#).unwrap();
        assert_eq!(f.actuated.load(Ordering::SeqCst), 2, "a second real call");

        let api = f.mgr.host_api_for_tests();
        // A guessed buffer that is too small, then one of the size it asked for.
        let (status, need, _) = actuate(api, "{}", 8);
        assert_eq!(status, FablexStatus::ErrBufferTooSmall);
        let (status, _, text) = actuate(api, "{}", need);
        assert_eq!(status, FablexStatus::Ok);
        assert!(text.contains("AdjustGold 3"), "{text}");
        assert_eq!(f.actuated.load(Ordering::SeqCst), 3);

        // Other arguments are another call, even with a kept answer waiting.
        assert_eq!(actuate(api, "{}", 0).0, FablexStatus::ErrBufferTooSmall);
        let (_, _, text) = actuate(api, r#"{"amount":1}"#, 4096);
        assert!(text.contains("AdjustGold 5"), "{text}");

        // An answer nobody read is gone in the next frame.
        assert_eq!(actuate(api, "{}", 0).0, FablexStatus::ErrBufferTooSmall);
        f.mgr.tick_all(0.016);
        let (_, _, text) = actuate(api, "{}", 4096);
        assert!(text.contains("AdjustGold 7"), "{text}");
    }

    #[test]
    fn a_contract_question_asks_each_provider_once() {
        let f = Fixture::new();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        f.scripts
            .interop()
            .provide_contract(
                "shop",
                "shop:discount",
                Some(GatherRule::Sum),
                ProviderKind::Lua,
                Arc::new(move |_| Ok(json!(count.fetch_add(1, Ordering::SeqCst) + 1))),
            )
            .unwrap();
        for nth in 1..=3 {
            let answer = f.api().contract_ask_json("shop:discount", "{}", None);
            assert_eq!(answer.unwrap().parse::<f64>().unwrap(), f64::from(nth));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn an_empty_cosave_value_reads_back_as_empty() {
        let f = Fixture::new();
        let api = f.api();
        let cosave = api.cosave().unwrap();
        cosave.set("note", b"").unwrap();
        assert_eq!(cosave.get("note").unwrap(), Some(Vec::new()));
        assert_eq!(cosave.get("other").unwrap(), None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn emit_refuses_what_lua_would_refuse() {
        let f = Fixture::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        f.api()
            .subscribe_event("*", move |topic, json| {
                log.lock().unwrap().push(format!("{topic} {json}"));
            })
            .unwrap();
        let api = f.mgr.host_api_for_tests();
        let emit = |topic: &str, payload: &str| {
            let s = FablexStr::from_str;
            // SAFETY: valid strings.
            unsafe { (api.emit_event.unwrap())(api.host_ctx, s(MOD), s(topic), s(payload)) }
        };
        // Only the game reports about actors, and only FableExt about saves.
        assert_eq!(
            emit("fablex.game.loaded", "{}"),
            FablexStatus::ErrPermissionDenied
        );
        assert_eq!(
            emit("actor.died", r#"{"handle":1}"#),
            FablexStatus::ErrPermissionDenied
        );
        assert_eq!(
            emit("editor.note", "{not json"),
            FablexStatus::ErrInvalidArg
        );
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(emit("editor.note", r#"{"a":1}"#), FablexStatus::Ok);
        assert_eq!(emit("editor.note", ""), FablexStatus::Ok);
        assert_eq!(
            *seen.lock().unwrap(),
            [r#"editor.note {"a":1}"#, "editor.note null"]
        );
    }

    /// A pipeline handler only computes a number, so its other calls may not change anything.
    #[test]
    fn a_pure_phase_refuses_calls_that_change_something() {
        let f = Fixture::new();
        let refused = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&refused);
        let kept = f.api().keep().unwrap();
        f.api()
            .pipeline_register(
                "economy.price",
                PipelinePhase::Additive,
                0,
                false,
                move |_| {
                    let api = kept.api().unwrap();
                    let cosave = api.cosave().unwrap();
                    let failures = [
                        api.emit_event("editor.x", &json!({})).is_err(),
                        cosave.set("x", b"1").is_err(),
                        cosave.actor(7).unwrap().set("x", b"1").is_err(),
                        api.morph_set(7, "editor:tall", 1.0, MorphOptions::default())
                            .is_err(),
                        api.lease_acquire(&LeaseSpec::world("camera"), None::<fn(&LeaseEvent)>)
                            .is_err(),
                        cosave.get("x").is_err(),
                    ];
                    log.lock().unwrap().extend(failures);
                    PipelineDecision::Value(1.0)
                },
            )
            .unwrap();
        let _ = f.scripts.pipelines().evaluate(
            "economy.price",
            0.0,
            &HookContext::new(HookPoint::Tick),
        );
        assert_eq!(
            *refused.lock().unwrap(),
            [true, true, true, true, true, false],
            "reading is fine"
        );
        assert!(f.scripts.leases().all().is_empty());
    }

    static TICKS: AtomicUsize = AtomicUsize::new(0);
    static TICK_FAILS: AtomicUsize = AtomicUsize::new(0);

    #[allow(unsafe_code)]
    unsafe extern "C" fn tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
        TICKS.fetch_add(1, Ordering::SeqCst);
        if TICK_FAILS.load(Ordering::SeqCst) != 0 {
            FablexStatus::ErrInternal
        } else {
            FablexStatus::Ok
        }
    }

    #[allow(unsafe_code)]
    unsafe extern "C" fn answer_one(
        _ctx: *mut c_void,
        _method: FablexStr,
        _args_json: FablexStr,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus {
        // SAFETY: the host's buffer.
        unsafe { super::copy_bytes_two_call(b"1", out_buf, buf_cap, out_len) }
    }

    /// While a plugin is suspended for its errors, or its mod is off for the loaded save, none of
    /// its code runs. Afterwards everything works again, and no frame task is lost.
    #[test]
    #[allow(unsafe_code)]
    fn no_plugin_code_runs_while_the_plugin_is_off() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        TICKS.store(0, Ordering::SeqCst);
        TICK_FAILS.store(0, Ordering::SeqCst);
        let mut f = Fixture::new();
        f.mgr
            .set_supervisor_policy(fablex_script::SupervisorPolicy {
                window_frames: 600,
                strikes_to_suspend: 3,
                suspend_frames: 10,
                max_suspensions: 5,
                forgive_frames: 36_000,
            });
        f.mgr.set_loading(Some(MOD));
        let api = *f.mgr.host_api_for_tests();
        let s = FablexStr::from_str;
        // SAFETY: valid strings, and a callback that lives as long as the process.
        let provided = unsafe {
            (api.provide_interface.unwrap())(
                api.host_ctx,
                s(MOD),
                s("api"),
                s("1.0.0"),
                Some(answer_one),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        assert_eq!(provided, FablexStatus::Ok);
        f.mgr.set_loading(None);
        let mut vtable = FablexPluginVTable::empty();
        vtable.on_tick = Some(tick);
        f.mgr.register_in_memory_plugin_for_tests(MOD, vtable);

        let events = Arc::new(AtomicUsize::new(0));
        let tasks = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&events);
        f.api()
            .subscribe_event("editor.ping", move |_, _| {
                count.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        f.api()
            .pipeline_register("economy.price", PipelinePhase::Additive, 0, false, |_| {
                PipelineDecision::Value(1.0)
            })
            .unwrap();

        // Everything a plugin can be called for, except its tick.
        let use_plugin = |f: &Fixture| {
            let count = Arc::clone(&tasks);
            f.api()
                .run_on_frame_thread(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap();
            f.scripts
                .event_bus()
                .emit("editor.ping", &json!({}))
                .unwrap();
            let price = f
                .scripts
                .pipelines()
                .evaluate("economy.price", 0.0, &HookContext::new(HookPoint::Tick))
                .value;
            let answer = f.scripts.interop().call(
                "shop",
                ProviderKind::Lua,
                "editor/api",
                None,
                "get",
                &json!(null),
            );
            (price, answer)
        };
        let counts = || {
            (
                TICKS.load(Ordering::SeqCst),
                events.load(Ordering::SeqCst),
                tasks.load(Ordering::SeqCst),
            )
        };

        let (price, answer) = use_plugin(&f);
        f.mgr.tick_all_at_frame(1, 0.016);
        assert_eq!((price, answer.unwrap()), (1.0, json!(1)));
        assert_eq!(counts(), (1, 1, 1));

        // Three failures suspend it from frame 4 to 14.
        TICK_FAILS.store(1, Ordering::SeqCst);
        for frame in 2..=4 {
            f.mgr.tick_all_at_frame(frame, 0.016);
        }
        TICK_FAILS.store(0, Ordering::SeqCst);
        let (price, answer) = use_plugin(&f);
        f.mgr.tick_all_at_frame(5, 0.016);
        assert_eq!(price, 0.0);
        assert!(matches!(answer, Err(InteropError::ProviderUnavailable(_))));
        assert_eq!(counts(), (4, 1, 1));
        f.mgr.tick_all_at_frame(14, 0.016);
        f.mgr.tick_all_at_frame(15, 0.016);
        assert_eq!(counts(), (6, 1, 2), "the task had waited");

        // The save does not fit this version of the mod.
        f.overlay.plugin_input().set_available(true);
        f.overlay.begin_input_frame();
        f.api().capture_input(InputDevices::KEYBOARD).unwrap();
        assert!(f.overlay.effective_capture().keyboard);
        f.scripts
            .set_save_disabled_mods(BTreeSet::from([MOD.to_owned()]));
        let (price, answer) = use_plugin(&f);
        f.mgr.tick_all_at_frame(16, 0.016);
        f.mgr.fire_world_ready();
        assert!(!f.overlay.effective_capture().keyboard, "given back");
        assert_eq!(price, 0.0);
        assert!(matches!(answer, Err(InteropError::ProviderUnavailable(_))));
        assert_eq!(counts(), (6, 1, 2));

        // Another save.
        f.scripts.set_save_disabled_mods(BTreeSet::new());
        let (price, answer) = use_plugin(&f);
        f.mgr.tick_all_at_frame(17, 0.016);
        assert_eq!((price, answer.unwrap()), (1.0, json!(1)));
        assert_eq!(counts(), (7, 2, 4));
    }

    static WORLDS: AtomicUsize = AtomicUsize::new(0);
    static WORLD_TICKS: AtomicUsize = AtomicUsize::new(0);
    static WORLD_TICK_FAILS: AtomicUsize = AtomicUsize::new(0);

    #[allow(unsafe_code)]
    unsafe extern "C" fn count_world(_ctx: *mut c_void) -> FablexStatus {
        // The tick of the same frame comes later.
        assert_eq!(WORLD_TICKS.load(Ordering::SeqCst), 0);
        WORLDS.fetch_add(1, Ordering::SeqCst);
        FablexStatus::Ok
    }

    #[allow(unsafe_code)]
    unsafe extern "C" fn world_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
        if WORLD_TICK_FAILS.load(Ordering::SeqCst) != 0 {
            return FablexStatus::ErrInternal;
        }
        WORLD_TICKS.fetch_add(1, Ordering::SeqCst);
        FablexStatus::Ok
    }

    /// A plugin that was suspended when the player loaded a save hears of it once it runs again,
    /// but not while a later save is still loading.
    #[test]
    fn a_suspended_plugin_gets_the_world_ready_it_missed() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let worlds = || WORLDS.load(Ordering::SeqCst);
        let mut f = Fixture::new();
        f.mgr
            .set_supervisor_policy(fablex_script::SupervisorPolicy {
                window_frames: 600,
                strikes_to_suspend: 1,
                suspend_frames: 10,
                max_suspensions: 5,
                forgive_frames: 36_000,
            });
        let mut vtable = FablexPluginVTable::empty();
        vtable.on_tick = Some(world_tick);
        vtable.on_world_ready = Some(count_world);
        f.mgr.register_in_memory_plugin_for_tests(MOD, vtable);
        // Suspends the plugin in `frame`. It runs again 10 frames later.
        let suspend = |frame: u64| {
            WORLD_TICKS.store(0, Ordering::SeqCst);
            WORLD_TICK_FAILS.store(1, Ordering::SeqCst);
            f.mgr.tick_all_at_frame(frame, 0.016);
            WORLD_TICK_FAILS.store(0, Ordering::SeqCst);
        };

        f.mgr.fire_world_ready();
        assert_eq!(worlds(), 1);

        suspend(10);
        f.mgr.fire_world_ready();
        f.mgr.tick_all_at_frame(19, 0.016);
        assert_eq!(worlds(), 1, "still suspended");
        f.mgr.tick_all_at_frame(20, 0.016);
        f.mgr.tick_all_at_frame(21, 0.016);
        assert_eq!(worlds(), 2, "once");
        assert_eq!(WORLD_TICKS.load(Ordering::SeqCst), 2);

        // The player loads another save, and the plugin resumes during the loading screen.
        suspend(100);
        f.mgr.fire_world_ready();
        f.mgr.begin_world_load();
        f.mgr.tick_all_at_frame(120, 0.016);
        assert_eq!(worlds(), 2);
        WORLD_TICKS.store(0, Ordering::SeqCst);
        f.mgr.fire_world_ready();
        assert_eq!(worlds(), 3);
    }

    /// Scripts see how the plugin of a mod is doing.
    #[test]
    fn plugin_state_follows_the_plugin() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        WORLD_TICK_FAILS.store(1, Ordering::SeqCst);
        let mut f = Fixture::new();
        f.mgr
            .set_supervisor_policy(fablex_script::SupervisorPolicy {
                window_frames: 600,
                strikes_to_suspend: 1,
                suspend_frames: 10,
                max_suspensions: 1,
                forgive_frames: 36_000,
            });
        f.scripts
            .load_inline_mod("viewer", "main.lua", "", None, None)
            .unwrap();
        let state = |f: &Fixture| {
            f.scripts
                .eval_json_in_mod(
                    "viewer",
                    "probe",
                    "return { fablex.mod.plugin_state('editor') or 'none', \
                     fablex.mod.plugin_state() or 'none' }",
                )
                .unwrap()
        };
        assert_eq!(state(&f), json!(["none", "none"]), "no plugin loader yet");
        f.scripts
            .set_native_states(f.mgr.supervisor_states_handle());
        assert_eq!(state(&f), json!(["none", "none"]));

        let mut vtable = FablexPluginVTable::empty();
        vtable.on_tick = Some(world_tick);
        f.mgr.register_in_memory_plugin_for_tests(MOD, vtable);
        assert_eq!(state(&f), json!(["running", "none"]));
        f.scripts
            .set_save_disabled_mods(BTreeSet::from([MOD.to_owned()]));
        assert_eq!(state(&f), json!(["disabled", "none"]));
        f.scripts.set_save_disabled_mods(BTreeSet::new());
        f.mgr.tick_all_at_frame(1, 0.016);
        assert_eq!(state(&f), json!(["suspended", "none"]));
        f.mgr.tick_all_at_frame(11, 0.016);
        assert_eq!(state(&f), json!(["quarantined", "none"]));
        f.mgr.unload_all();
        assert_eq!(state(&f), json!(["none", "none"]));
    }

    /// The plugin reads the flag that the mod's script set, and no other mod's.
    #[test]
    fn a_plugin_reads_the_world_flags_of_its_mod() {
        let f = Fixture::new();
        f.scripts
            .load_inline_mod(
                MOD,
                "main.lua",
                "fablex.act.set_world_flag('editor:act1/gate', 3)",
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            f.api().world_flag("editor:act1/gate").unwrap(),
            Some(json!(3))
        );
        assert_eq!(f.api().world_flag("editor:act1_gate").unwrap(), None);
        for foreign in ["other:gate", "fable:gate", "gate"] {
            assert!(f.api().world_flag(foreign).is_err(), "{foreign}");
        }
    }
}
