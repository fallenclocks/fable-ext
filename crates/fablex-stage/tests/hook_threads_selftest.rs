//! The self-test case `lua.hook_threads` with its real test mod and a stand-in for the game's
//! function: it must pass when hooks work on other threads, and fail when they do not.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_addrlib::{
    Addressing, FunctionPrototype, HookArgValue, HookError, ScriptHookInstall, ScriptedHookFn,
};
use fablex_bridge_api::MockEngineBridge;
use fablex_core::hook_threads_selftest::selftest_step;
use fablex_core::selftest::{self, BootFacts, TickFacts, LUA_CALL_MOD_ID, STANDIN_CALL_ID};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{ScriptHost, ScriptHostOptions};
use serde_json::{json, Value};

/// A game with one function, which returns 1.
#[derive(Default)]
struct Game {
    hook: Mutex<Option<ScriptedHookFn>>,
    /// Hooks only run on the thread that made this, as before `#389`.
    only_thread: Option<std::thread::ThreadId>,
}

impl Addressing for Game {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        (id == STANDIN_CALL_ID)
            .then_some(0x1000)
            .ok_or_else(|| format!("no '{id}'"))
    }
    fn build_info(&self) -> Value {
        json!({ "known_build": true })
    }
    fn prototype(&self, _: &str) -> Option<FunctionPrototype> {
        Some(FunctionPrototype::four_ints())
    }
    fn call_function(
        &self,
        _: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        fablex_addrlib::check_call_args(id, &FunctionPrototype::four_ints(), args)?;
        let hook = self.hook.lock().unwrap().clone();
        let here = std::thread::current().id();
        Ok(match hook {
            Some(hook) if self.only_thread.is_none_or(|t| t == here) => {
                hook(args, &|_| HookArgValue::Int(1))
            }
            _ => HookArgValue::Int(1),
        })
    }
    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!("the test mod is Lua")
    }
    fn hook_scripted(
        &self,
        _: &str,
        _: u64,
        _: usize,
        _: FunctionPrototype,
        hook: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        *self.hook.lock().unwrap() = Some(hook);
        Ok(ScriptHookInstall {
            handle: 1,
            existing_owners: Vec::new(),
        })
    }
    fn unhook(&self, _: &str, _: u64) -> Result<(), HookError> {
        *self.hook.lock().unwrap() = None;
        Ok(())
    }
    fn unhook_all(&self, _: &str, _side: fablex_bridge_api::ModSide) {
        *self.hook.lock().unwrap() = None;
    }
}

fn run(game: Game) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("_config")).unwrap();
    std::fs::create_dir_all(tmp.path().join("_selftest")).unwrap();
    std::fs::write(
        tmp.path().join("_config/fablex.toml"),
        "[selftest]\nenabled = true\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("_selftest/plan.json"),
        r#"{ "nonce": "n", "scenario": "full", "cases": ["lua.hook_threads"] }"#,
    )
    .unwrap();
    let facts = BootFacts {
        addr_table: Some(json!({ "known_build": true })),
        addr_call_id: true,
        ..BootFacts::default()
    };
    selftest::start(tmp.path(), &facts).unwrap();

    let mod_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/selftest/mods")
        .join(LUA_CALL_MOD_ID);
    let manifest =
        serde_json::from_str(&std::fs::read_to_string(mod_dir.join("manifest.json")).unwrap());
    let game = Arc::new(game);
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new()),
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
        config_override_dir: None,
    });
    host.set_addressing(Some(game.clone() as Arc<dyn Addressing>));
    host.load_resolved_mods(
        &[ResolvedMod {
            mod_id: LUA_CALL_MOD_ID.to_owned(),
            priority: 0,
            manifest: ModManifest::from_json_value(manifest.unwrap(), Some(LUA_CALL_MOD_ID), None)
                .unwrap(),
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        }],
        None,
    );

    let results = tmp.path().join("_runtime/selftest/results.jsonl");
    let start = Instant::now();
    for frame in 1.. {
        host.run_frame(1.0 / 60.0);
        selftest_step(Some(game.clone()), &host, frame);
        selftest::tick(&TickFacts {
            frames_ticked: frame,
            ..TickFacts::default()
        });
        if !selftest::waits_for("lua.hook_threads") && frame > 130 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no result");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        game.hook.lock().unwrap().is_none(),
        "the mod removed its hook"
    );
    selftest::stop();
    std::fs::read_to_string(results)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|l| l["id"] == "lua.hook_threads" && l["status"] != "started")
        .expect("a result")
}

#[test]
fn passes_only_when_hooks_run_on_other_threads() {
    let good = run(Game::default());
    assert_eq!(good["status"], "PASS", "{good}");
    let detail = good["detail"].as_str().unwrap();
    assert!(detail.contains("outside the frame thread"), "{detail}");

    let bad = run(Game {
        only_thread: Some(std::thread::current().id()),
        ..Game::default()
    });
    assert_eq!(bad["status"], "FAIL", "{bad}");
}
