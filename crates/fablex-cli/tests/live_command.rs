//! `fablex live`, `fablex mcp --live` and `fablex dev` against the runtime's own side of the
//! live link.
#![cfg(feature = "full-dev")]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use fablex_core::live_link::LiveLink;
use fablex_script::{Console, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value};

fn fablex(args: &[&str], game: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fablex"));
    cmd.args(args).env("FABLEX_GAME_DIR", game);
    cmd
}

/// Runs `check` while a game with the mod `hero` draws frames.
fn with_game(check: impl FnOnce(&Path)) {
    let dir = tempfile::tempdir().unwrap();
    let mods_dir = dir.path().join("FableExtMods");
    std::fs::create_dir_all(mods_dir.join("_runtime")).unwrap();
    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(fablex_bridge_api::MockEngineBridge::new()),
        multiplexer: Arc::default(),
        cosave: Arc::default(),
        config_override_dir: None,
    }));
    let script = "health = 80\nfablex.log.info('hero is here')";
    host.load_inline_mod("hero", "init.lua", script, None, None)
        .unwrap();
    let mut link = LiveLink::start(
        &mods_dir,
        Arc::clone(&host),
        Console::new(Arc::clone(&host)),
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let frames = std::thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            let mut frame = 0;
            while !stop.load(Ordering::Acquire) {
                frame += 1;
                link.tick(frame);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(dir.path())));
    stop.store(true, Ordering::Release);
    frames.join().unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn text(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn live_runs_lua_and_shows_what_happens() {
    with_game(|game| {
        let run = |args: &[&str]| fablex(args, game).output().unwrap();
        assert_eq!(text(&run(&["live", "lua", "1 + 1"])), "2");
        assert_eq!(
            text(&run(&[
                "live",
                "lua",
                "--mod",
                "hero",
                "{ health, 'x' }",
                "--json"
            ])),
            "[80,\"x\"]"
        );
        assert!(text(&run(&["live", "status"])).contains("hero  active"));
        assert!(text(&run(&["live", "console", "mods"])).contains("hero"));
        assert_eq!(
            text(&run(&["live", "wait", "--mod", "hero", "health > 5"])),
            "true"
        );
        assert_eq!(
            text(&run(&[
                "live",
                "watch",
                "--mod",
                "hero",
                "health",
                "--changes",
                "1"
            ])),
            "80"
        );
        text(&run(&["live", "reload", "hero"]));
        let bad = run(&["live", "lua", "error('oops')"]);
        assert!(!bad.status.success());
        assert!(String::from_utf8_lossy(&bad.stderr).contains("oops"));

        let mut log = fablex(&["live", "log", "--mod", "hero", "--history"], game)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(log.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let _ = log.kill();
        let _ = log.wait();
        assert_eq!(line.trim(), "[info] hero: hero is here");
    });
}

#[test]
fn without_a_game_the_message_says_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("FableExtMods")).unwrap();
    let out = fablex(&["live", "status"], dir.path()).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("live_link = true"));
}

/// Sends each request to `fablex mcp` and returns the answers.
fn mcp(args: &[&str], game: &Path, requests: &[Value]) -> Vec<Value> {
    let mut child = fablex(args, game)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, request) in requests.iter().enumerate() {
        let mut request = request.clone();
        request["jsonrpc"] = "2.0".into();
        request["id"] = id.into();
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    text(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_reaches_the_game_only_with_live() {
    with_game(|game| {
        let call = |name: &str, args: Value| json!({"method": "tools/call", "params": {"name": name, "arguments": args}});
        let list = json!({"method": "tools/list"});
        let lua = call(
            "fablex_live_lua",
            json!({"mod": "hero", "code": "fablex.log.info('from the tool') return health"}),
        );

        let plain = mcp(&["mcp"], game, &[list.clone(), lua.clone()]);
        assert!(!plain[0].to_string().contains("fablex_live_"));
        assert_eq!(plain[1]["result"]["isError"], true);

        let broken = call("fablex_live_lua", json!({"code": "error('oops')"}));
        let live = mcp(&["mcp", "--live"], game, &[list, lua, broken]);
        assert!(live[0].to_string().contains("fablex_live_lua"));
        let result: Value =
            serde_json::from_str(live[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(result["result"], 80);
        let log = result["log"].to_string();
        assert!(
            log.contains("hero is here") && log.contains("from the tool"),
            "{log}"
        );
        assert_eq!(live[2]["result"]["isError"], true);
        assert!(live[2].to_string().contains("oops"));
    });
}
