//! The live link end to end: a tool on one side, frames on the other. On Windows this runs over
//! the real named pipe.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fablex_core::live_link::LiveLink;
use fablex_scene::live_link::{LiveClient, LiveInfo};
use fablex_script::{Console, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value};

fn script_host() -> Arc<ScriptHost> {
    Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(fablex_bridge_api::MockEngineBridge::new()),
        multiplexer: Arc::default(),
        cosave: Arc::default(),
        config_override_dir: None,
    }))
}

/// Draws frames on its own thread, as the game does.
struct Game {
    dir: tempfile::TempDir,
    host: Arc<ScriptHost>,
    stop: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    thread: Option<JoinHandle<LiveLink>>,
}

impl Game {
    fn start(frame_time: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = script_host();
        host.load_inline_mod("hero", "init.lua", "health = 80", None, None)
            .unwrap();
        let mut link = LiveLink::start(
            dir.path(),
            Arc::clone(&host),
            Console::new(Arc::clone(&host)),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let thread = std::thread::spawn({
            let (stop, frames) = (Arc::clone(&stop), Arc::clone(&frames));
            move || {
                while !stop.load(Ordering::Acquire) {
                    link.tick(frames.fetch_add(1, Ordering::AcqRel) + 1);
                    std::thread::sleep(frame_time);
                }
                link
            }
        });
        Self {
            dir,
            host,
            stop,
            frames,
            thread: Some(thread),
        }
    }

    fn mods_dir(&self) -> &Path {
        self.dir.path()
    }

    fn tool(&self) -> LiveClient {
        LiveClient::connect(self.mods_dir()).unwrap()
    }

    /// Stops drawing and closes the link.
    fn quit(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(self.thread.take().unwrap().join().unwrap());
    }
}

fn lua(code: &str) -> Value {
    json!({"op": "lua", "code": code})
}

const FRAME: Duration = Duration::from_millis(1);

#[test]
fn results_come_back_as_data() {
    let mut game = Game::start(FRAME);
    let mut tool = game.tool();
    let get = |tool: &mut LiveClient, r: Value| tool.request(r);
    assert_eq!(get(&mut tool, lua("1 + 1")), Ok(json!(2)));
    assert_eq!(
        get(&mut tool, lua("{ name = 'Hero', items = { 1, 2 } }")),
        Ok(json!({"name": "Hero", "items": [1, 2]}))
    );
    // Several lines, and a value that stays for the next request.
    assert_eq!(
        get(&mut tool, lua("x = 4\nlocal y = x * 2\nreturn y")),
        Ok(json!(8))
    );
    assert_eq!(get(&mut tool, lua("x")), Ok(json!(4)));
    // Longer than a console line may be.
    let long = format!("#'{}'", "a".repeat(100_000));
    assert_eq!(get(&mut tool, lua(&long)), Ok(json!(100_000)));
    assert_eq!(
        get(
            &mut tool,
            json!({"op": "lua", "mod": "hero", "code": "health"})
        ),
        Ok(json!(80))
    );
    let lines = get(&mut tool, json!({"op": "console", "line": "mods"})).unwrap();
    assert!(lines.to_string().contains("hero"), "{lines}");
    let mods = get(&mut tool, json!({"op": "mods"})).unwrap();
    assert_eq!(
        (&mods[0]["mod"], &mods[0]["state"]),
        (&json!("hero"), &json!("active"))
    );
    let stats = get(&mut tool, json!({"op": "stats"})).unwrap();
    assert!(
        stats["frame"].as_u64() > Some(0) && stats["tools"] == 1,
        "{stats}"
    );
    get(
        &mut tool,
        json!({"op": "lua", "mod": "hero", "code": "health = 1"}),
    )
    .unwrap();
    get(&mut tool, json!({"op": "reload", "mod": "hero"})).unwrap();
    assert_eq!(
        get(
            &mut tool,
            json!({"op": "lua", "mod": "hero", "code": "health"})
        ),
        Ok(json!(80))
    );
    game.quit();
    assert!(!LiveInfo::path(game.mods_dir()).exists());
    assert!(tool.request(lua("1")).is_err());
}

#[test]
fn a_mistake_never_switches_a_mod_off() {
    let mut game = Game::start(FRAME);
    let mut tool = game.tool();
    for code in [
        "error('oops')",
        "nope(",
        "while true do end",
        "local t = {} ; t[1] = t ; return t",
    ] {
        let err = tool
            .request(json!({"op": "lua", "mod": "hero", "code": code}))
            .unwrap_err();
        assert!(!err.is_empty(), "{code}");
        assert_eq!(
            tool.request(json!({"op": "lua", "mod": "hero", "code": "health"})),
            Ok(json!(80)),
            "after {code}: {err}"
        );
    }
    for bad in [
        json!({"op": "fly"}),
        json!({"op": 5}),
        json!({"op": "reload"}),
    ] {
        assert!(tool.request(bad).is_err());
    }
    assert!(tool
        .request(json!({"op": "lua", "mod": "none", "code": "1"}))
        .is_err());
    assert_eq!(tool.request(lua("1")), Ok(json!(1)));
    game.quit();
}

#[test]
fn log_lines_and_changes_arrive_on_their_own() {
    let mut game = Game::start(FRAME);
    let mut tool = game.tool();
    tool.request(json!({"op": "subscribe", "mod": "hero", "level": "info"}))
        .unwrap();
    let watch = tool
        .send(json!({"op": "watch", "mod": "hero", "code": "health", "every_ms": 0}))
        .unwrap();
    tool.answer(watch).unwrap();
    assert_eq!(tool.next_event().unwrap()["value"], 80);

    let mut other = game.tool();
    let run = |other: &mut LiveClient, code: &str| {
        other
            .request(json!({"op": "lua", "mod": "hero", "code": code}))
            .unwrap();
    };
    run(&mut other, "fablex.log.debug('hidden')");
    run(&mut other, "fablex.log.info('seen')");
    let event = tool.next_event().unwrap();
    assert_eq!(
        (&event["event"], &event["text"]),
        (&json!("log"), &json!("seen"))
    );
    run(&mut other, "health = 50");
    let event = tool.next_event().unwrap();
    assert_eq!(
        (&event["event"], &event["value"], &event["id"]),
        (&json!("value"), &json!(50), &json!(watch))
    );

    // A watch whose code fails ends, and says why.
    run(&mut other, "health = nil");
    assert_eq!(tool.next_event().unwrap()["value"], Value::Null);
    let broken = tool.send(json!({"op": "watch", "code": "a.b"})).unwrap();
    tool.answer(broken).unwrap();
    assert_eq!(tool.next_event().unwrap()["event"], "ended");
    tool.request(json!({"op": "unwatch", "watch": watch}))
        .unwrap();
    assert!(tool
        .request(json!({"op": "unwatch", "watch": watch}))
        .is_err());

    // `wait` answers when the value is there, or when the time is up.
    let wait = tool
        .send(json!({"op": "wait", "mod": "hero", "code": "done"}))
        .unwrap();
    run(&mut other, "done = 'yes'");
    assert_eq!(tool.answer(wait), Ok(json!("yes")));
    let err = tool
        .request(json!({"op": "wait", "code": "false", "timeout_ms": 20}))
        .unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    game.quit();
}

#[test]
fn many_tools_work_at_once_and_a_silent_one_holds_up_nobody() {
    let mut game = Game::start(FRAME);
    // Asks for a lot and never reads.
    let mut silent = game.tool();
    silent.send(json!({"op": "subscribe"})).unwrap();
    silent
        .send(json!({"op": "watch", "every_ms": 0, "code": "n = (n or 0) + 1 return ('x'):rep(9999) .. n"}))
        .unwrap();
    let dir = game.mods_dir().to_path_buf();
    let tools: Vec<_> = (0..8)
        .map(|t| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let mut tool = LiveClient::connect(&dir).unwrap();
                let ids: Vec<_> = (0..200)
                    .map(|i| (tool.send(lua(&format!("{t} * 1000 + {i}"))).unwrap(), i))
                    .collect();
                for (id, i) in ids {
                    assert_eq!(tool.answer(id), Ok(json!(t * 1000 + i)));
                }
            })
        })
        .collect();
    for tool in tools {
        tool.join().unwrap();
    }
    drop(silent);
    // Everything a tool left behind is gone.
    let mut tool = game.tool();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let stats = tool.request(json!({"op": "stats"})).unwrap();
        if stats["tools"] == 1 && stats["watches"] == 0 {
            break;
        }
        assert!(Instant::now() < end, "{stats}");
        std::thread::sleep(FRAME);
    }
    game.quit();
}

#[test]
fn a_request_that_is_too_long_ends_the_connection_with_a_reason() {
    let mut game = Game::start(FRAME);
    let mut tool = game.tool();
    let err = tool
        .request(lua(
            &"a".repeat(fablex_scene::live_link::MAX_REQUEST_BYTES + 1)
        ))
        .unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(game.tool().request(lua("1")), Ok(json!(1)));
    game.quit();
}

/// What the link costs a frame, and how fast it answers. Prints numbers:
/// `cargo test --release -p fablex-stage --test live_link -- --ignored --nocapture`
#[test]
#[ignore = "measures"]
fn cost() {
    let dir = tempfile::tempdir().unwrap();
    let host = script_host();
    let mut link = LiveLink::start(
        dir.path(),
        Arc::clone(&host),
        Console::new(Arc::clone(&host)),
    )
    .unwrap();
    let per_tick = |link: &mut LiveLink, n: u64| {
        let start = Instant::now();
        for i in 0..n {
            std::hint::black_box(&mut *link).tick(i);
        }
        start.elapsed().as_nanos() as f64 / n as f64
    };
    println!(
        "no tool connected: {:.1} ns per frame",
        per_tick(&mut link, 5_000_000)
    );
    let idle = LiveClient::connect(dir.path()).unwrap();
    println!(
        "tool connected, idle: {:.1} ns per frame",
        per_tick(&mut link, 5_000_000)
    );
    drop(idle);
    drop(link);

    // 60 frames a second, and frames one after the other.
    for (name, frame) in [
        ("60 fps", Duration::from_micros(16_667)),
        ("no frame limit", Duration::ZERO),
    ] {
        let mut game = Game::start(frame);
        let mut tool = game.tool();
        let mut times: Vec<f64> = (0..100)
            .map(|_| {
                let start = Instant::now();
                tool.request(lua("1 + 1")).unwrap();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        println!(
            "{name}: 100 requests, each after the last answer: {:.1} ms",
            times.iter().sum::<f64>()
        );
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: one request at a time, {:.3} ms median, {:.3} ms at most",
            times[50], times[99]
        );
        let n = 5_000;
        let start = Instant::now();
        let sender = std::thread::spawn({
            let dir = game.mods_dir().to_path_buf();
            move || {
                let mut tool = LiveClient::connect(&dir).unwrap();
                for batch in 0..n / 500 {
                    let ids: Vec<_> = (0..500).map(|_| tool.send(lua("1 + 1")).unwrap()).collect();
                    for id in ids {
                        tool.answer(id).unwrap();
                    }
                    std::hint::black_box(batch);
                }
            }
        });
        sender.join().unwrap();
        println!(
            "{name}: {:.0} requests a second",
            n as f64 / start.elapsed().as_secs_f64()
        );
        let before = tool.request(json!({"op": "stats"})).unwrap();
        println!("  {before}");
        for i in 0..20 {
            let id = tool
                .send(json!({"op": "watch", "every_ms": 0, "code": format!("{i}")}))
                .unwrap();
            tool.answer(id).unwrap();
        }
        let a = tool.request(json!({"op": "stats"})).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let b = tool.request(json!({"op": "stats"})).unwrap();
        let total = |v: &Value| {
            v["avg_us_per_frame_with_work"].as_f64().unwrap()
                * v["frames_with_work"].as_f64().unwrap()
        };
        let frames =
            b["frames_with_work"].as_f64().unwrap() - a["frames_with_work"].as_f64().unwrap();
        println!(
            "  20 watches on every frame: {:.1} us per frame",
            (total(&b) - total(&a)) / frames
        );
        let _ = (&game.host, &game.frames);
        game.quit();
    }
}
