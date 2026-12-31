//! `fablex live`: talk to the running game (`[dev] live_link`).

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fablex_scene::live_link::{LiveClient, LiveInfo};
use serde_json::{json, Value};

use crate::cli::{LiveArgs, LiveCommand};
use crate::commands::bisect::resolve_mods_dir;

/// The mods folder of the game given with `--game` or `FABLEX_GAME_DIR`, or the current folder.
pub(crate) fn live_mods_dir(game: Option<&Path>) -> Result<PathBuf, String> {
    let from_env = std::env::var_os("FABLEX_GAME_DIR").map(PathBuf::from);
    resolve_mods_dir(game.or(from_env.as_deref()))
}

/// Runs `fablex live`.
pub fn execute(args: &LiveArgs) -> Result<(), String> {
    let mods_dir = live_mods_dir(args.game.as_deref())?;
    let mut game = LiveClient::connect(&mods_dir)?;
    let print = |value: &Value| {
        if args.json {
            println!("{value}");
        } else {
            println!("{}", plain(value));
        }
    };
    match &args.command {
        LiveCommand::Status => {
            let mods = game.request(json!({"op": "mods"}))?;
            let answer_ms = answer_ms(&mut game)?;
            let stats = game.request(json!({"op": "stats"}))?;
            if args.json {
                println!(
                    "{}",
                    json!({"stats": stats, "mods": mods, "answer_ms": answer_ms})
                );
                return Ok(());
            }
            println!(
                "Connected. The game is at frame {} and answers in {answer_ms} ms.",
                stats["frame"]
            );
            for m in mods.as_array().into_iter().flatten() {
                println!(
                    "  {}  {}  {:.3} ms per frame",
                    m["mod"].as_str().unwrap_or_default(),
                    m["state"].as_str().unwrap_or_default().replace('_', " "),
                    m["avg_ms"].as_f64().unwrap_or_default()
                );
            }
        }
        LiveCommand::Lua { code, mod_id } => {
            let mut text = code.clone();
            if text == "-" {
                text.clear();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| format!("read stdin: {e}"))?;
            }
            print(&game.request(json!({"op": "lua", "code": text, "mod": mod_id}))?);
        }
        LiveCommand::Console { line } => {
            let lines = game.request(json!({"op": "console", "line": line.join(" ")}))?;
            if args.json {
                println!("{lines}");
            } else {
                for line in lines.as_array().into_iter().flatten() {
                    println!("{}", plain(line));
                }
            }
        }
        LiveCommand::Reload { mod_id } => {
            game.request(json!({"op": "reload", "mod": mod_id}))?;
            print(&json!(format!("Reloaded {mod_id}.")));
        }
        LiveCommand::Wait {
            code,
            mod_id,
            timeout,
        } => {
            let request = json!({
                "op": "wait", "code": code, "mod": mod_id,
                "timeout_ms": timeout.saturating_mul(1000),
            });
            print(&game.request(request)?);
        }
        LiveCommand::Log {
            mod_id,
            level,
            history,
        } => {
            game.request(
                json!({"op": "subscribe", "mod": mod_id, "level": level, "history": history}),
            )?;
            loop {
                let event = game.next_event()?;
                if args.json {
                    println!("{event}");
                } else {
                    println!("{}", event_text(&event));
                }
            }
        }
        LiveCommand::Watch {
            code,
            mod_id,
            every_ms,
            changes,
        } => {
            let request = json!({
                "op": "watch", "code": code, "mod": mod_id, "every_ms": every_ms,
            });
            game.request(request)?;
            let mut left = *changes;
            while left != Some(0) {
                let event = game.next_event()?;
                if event["event"] == "ended" {
                    return Err(plain(&event["error"]));
                }
                if args.json {
                    println!("{event}");
                } else {
                    println!("{}", plain(&event["value"]));
                }
                left = left.map(|n| n - 1);
            }
        }
    }
    Ok(())
}

/// How long one answer takes, in milliseconds: the average of 20 requests one after another.
fn answer_ms(game: &mut LiveClient) -> Result<f64, String> {
    const TIMES: u32 = 20;
    let start = std::time::Instant::now();
    for _ in 0..TIMES {
        game.request(json!({"op": "stats"}))?;
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(TIMES);
    Ok((ms * 100.0).round() / 100.0)
}

/// Text as it is, everything else as JSON.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

/// One log line, problem or gap, for a terminal.
pub(crate) fn event_text(event: &Value) -> String {
    let s = |key: &str| event[key].as_str().unwrap_or_default();
    match s("event") {
        "log" => format!("[{}] {}: {}", s("level"), s("mod"), s("text")),
        "problem" => {
            let mut text = format!("[{}] {}: {}", s("level"), s("code"), s("text"));
            if !s("why").is_empty() {
                text.push_str("\n  ");
                text.push_str(&s("why").replace('\n', "\n  "));
            }
            text
        }
        "missed" => format!("({} older lines are gone)", event["count"]),
        _ => event.to_string(),
    }
}

/// For `fablex dev`: hands every log line of `mod_id` to `show`, across game restarts.
/// `show` first gets `None` whenever a game was found.
pub(crate) fn follow_log(mods_dir: &Path, mod_id: &str, mut show: impl FnMut(Option<&Value>)) {
    loop {
        // Nothing to try while no game is there.
        if LiveInfo::load(mods_dir).is_some() {
            if let Ok(mut game) = LiveClient::connect(mods_dir) {
                let ask = json!({"op": "subscribe", "mod": mod_id, "history": true});
                if game.request(ask).is_ok() {
                    show(None);
                    while let Ok(event) = game.next_event() {
                        show(Some(&event));
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The live tools of `fablex mcp --live`.
#[derive(Debug)]
pub(crate) struct LiveTools {
    mods_dir: PathBuf,
    game: Option<(LiveInfo, LiveClient)>,
}

/// Newest log events that one tool result holds.
const MAX_EVENTS: usize = 200;

impl LiveTools {
    pub(crate) fn new(mods_dir: PathBuf) -> Self {
        Self {
            mods_dir,
            game: None,
        }
    }

    pub(crate) fn definitions() -> Vec<Value> {
        let tool = |name: &str, about: &str, properties: Value, required: &[&str]| {
            json!({
                "name": name,
                "description": format!("{about} Acts on the RUNNING GAME. `log` has what the mods logged since the last call."),
                "inputSchema": {"type": "object", "properties": properties, "required": required}
            })
        };
        let code = json!({"type": "string", "description": "Lua 5.4: an expression, or lines that end with `return`"});
        let in_mod = json!({"type": "string", "description": "Run it inside this mod, with its globals. Default: a VM of its own"});
        vec![
            tool(
                "fablex_live_status",
                "The loaded Lua mods, their state and time per frame.",
                json!({}),
                &[],
            ),
            tool(
                "fablex_live_lua",
                "Run Lua and return its value as JSON. A mistake in the code never switches a mod off.",
                json!({"code": code, "mod": in_mod}),
                &["code"],
            ),
            tool(
                "fablex_live_console",
                "Run a line of the in-game console, such as `help`, `perf`, `hooks` or `ids health`.",
                json!({"line": {"type": "string"}}),
                &["line"],
            ),
            tool(
                "fablex_live_wait",
                "Wait until Lua code gives something other than false or nil, and return that.",
                json!({"code": code, "mod": in_mod, "timeout_s": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Default 30"}}),
                &["code"],
            ),
            tool(
                "fablex_live_reload",
                "Reload a mod's Lua scripts from disk.",
                json!({"mod": {"type": "string"}}),
                &["mod"],
            ),
        ]
    }

    pub(crate) fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        let mut request = match name {
            "fablex_live_status" => json!({"op": "mods"}),
            "fablex_live_lua" => json!({"op": "lua"}),
            "fablex_live_console" => json!({"op": "console"}),
            "fablex_live_wait" => json!({"op": "wait"}),
            "fablex_live_reload" => json!({"op": "reload"}),
            _ => return Err(format!("unknown tool '{name}'")),
        };
        for key in ["code", "mod", "line"] {
            if let Some(value) = args.get(key).filter(|v| v.is_string()) {
                request[key] = value.clone();
            }
        }
        if let Some(seconds) = args.get("timeout_s").and_then(Value::as_u64) {
            request["timeout_ms"] = (seconds.min(600) * 1000).into();
        }
        let game = self.connected()?;
        let result = game.request(request);
        let mut log = game.take_events();
        let older = log.len().saturating_sub(MAX_EVENTS);
        log.drain(..older);
        match result {
            Ok(result) => Ok(json!({"result": result, "log": log, "log_lines_left_out": older})),
            Err(error) => {
                let mut text = error;
                for event in &log {
                    text.push('\n');
                    text.push_str(&event_text(event));
                }
                Err(text)
            }
        }
    }

    /// The connection, made anew when the game was started again.
    fn connected(&mut self) -> Result<&mut LiveClient, String> {
        let now = LiveInfo::load(&self.mods_dir);
        if self.game.as_ref().map(|(info, _)| info) != now.as_ref() {
            self.game = None;
        }
        if self.game.is_none() {
            let mut game = LiveClient::connect(&self.mods_dir)?;
            game.request(json!({"op": "subscribe", "history": true}))?;
            // `connect` failed if there was no file.
            let info = now.ok_or("the game was just closed")?;
            self.game = Some((info, game));
        }
        let (_, game) = self.game.as_mut().ok_or("not connected")?;
        Ok(game)
    }
}
