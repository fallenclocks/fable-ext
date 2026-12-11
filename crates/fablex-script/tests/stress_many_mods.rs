//! A load order the size of a heavily modded game: 120 Lua mods that each use events,
//! timers, config and the co-save, booted and run for 300 frames in the mock.
//!
//! Prints boot time, frame time and Lua memory (`cargo test -p fablex-script --test
//! stress_many_mods -- --nocapture`), and fails if they leave generous bounds. The bounds
//! hold for unoptimized test builds on CI runners; a release build is far faster.

use std::time::{Duration, Instant};

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::ScriptHost;
use serde_json::json;

const MODS: usize = 120;
const FRAMES: usize = 300;

fn script(i: usize) -> String {
    let next = (i + 1) % MODS;
    format!(
        r#"
local seen = 0
local ticks = 0
fablex.events.on("stress_{next}.ping", function(p) seen = seen + p.n end)
fablex.every(0.25, function()
  fablex.events.emit("stress_{i}.ping", {{ n = 1 }})
end)
function on_world_ready()
  fablex.cosave.set("boots", (fablex.cosave.get("boots") or 0) + 1)
  fablex.log.info("ready " .. tostring(fablex.config.get("greeting")))
end
function on_tick(dt)
  ticks = ticks + 1
  local t = {{}}
  for k = 1, 20 do t[k] = k * dt end
end
function on_shutdown()
  fablex.log.info("seen=" .. seen .. " ticks=" .. ticks)
end
"#
    )
}

fn stress_mod(root: &std::path::Path, i: usize) -> ResolvedMod {
    let id = format!("stress_{i}");
    let dir = root.join(&id);
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("scripts/main.lua"), script(i)).unwrap();
    std::fs::write(
        dir.join("config.defaults.toml"),
        format!("greeting = \"hello from {id}\"\n"),
    )
    .unwrap();
    let manifest = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
            "tiers": { "scripts": ["scripts/main.lua"] }
        }),
        None,
        None,
    )
    .unwrap();
    ResolvedMod {
        mod_id: id,
        priority: i as u64,
        manifest,
        mod_dir: Some(dir),
        real_path: None,
        source_mod_name: None,
    }
}

#[test]
fn hundred_and_twenty_lua_mods_boot_and_run_within_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let mods: Vec<ResolvedMod> = (0..MODS).map(|i| stress_mod(tmp.path(), i)).collect();
    let host = ScriptHost::with_mock_bridge();

    let started = Instant::now();
    host.load_resolved_mods(&mods, None);
    let _ = host.dispatch_lifecycle_global("on_init", None);
    let _ = host.dispatch_lifecycle_global("on_world_pre_init", None);
    let _ = host.dispatch_lifecycle_global("on_world_ready", None);
    let boot = started.elapsed();

    assert!(
        host.quarantined_mods().is_empty(),
        "quarantined: {:?}\n{:#?}",
        host.quarantined_mods(),
        host.diagnostics()
    );
    assert_eq!(host.loaded_mod_ids().len(), MODS);
    let ready = host
        .logs()
        .iter()
        .filter(|l| l.message.starts_with("ready hello from stress_"))
        .count();
    assert_eq!(ready, MODS, "every mod reads its own config");

    let mut frame_times = Vec::with_capacity(FRAMES);
    let mut deferred = 0usize;
    for _ in 0..FRAMES {
        let t = Instant::now();
        let report = host.run_frame(1.0 / 60.0);
        frame_times.push(t.elapsed());
        deferred += report.mods_deferred;
    }
    frame_times.sort();
    let total: Duration = frame_times.iter().sum();
    let avg = total / u32::try_from(FRAMES).unwrap();
    let p95 = frame_times[FRAMES * 95 / 100];

    let memory = host.lua_memory_bytes();
    let total_mem: usize = memory.values().sum();
    let max_mem = memory.values().copied().max().unwrap_or(0);

    let _ = host.dispatch_lifecycle_global("on_shutdown", None);
    // Every mod got the pings of its neighbour (5 s of frames, one ping per 0.25 s).
    let quiet = host
        .logs()
        .iter()
        .filter(|l| l.message.starts_with("seen=0 "))
        .count();
    assert_eq!(quiet, 0, "some mods never heard their neighbour");

    eprintln!(
        "{MODS} Lua mods: boot {boot:?}, frame avg {avg:?} p95 {p95:?} ({deferred} mod runs \
         deferred by the frame budget), Lua memory {} KiB total, {} KiB max per mod",
        total_mem / 1024,
        max_mem / 1024
    );
    assert!(boot < Duration::from_secs(20), "boot took {boot:?}");
    assert!(avg < Duration::from_millis(25), "average frame {avg:?}");
    assert!(max_mem < 1024 * 1024, "a mod uses {max_mem} bytes");
    assert!(total_mem < MODS * 512 * 1024, "{total_mem} bytes in total");
}
