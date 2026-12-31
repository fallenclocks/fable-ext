//! `fablex mcp` — Model Context Protocol (MCP) stdio JSON-RPC 2.0 server exposing read-only
//! FableExt tooling (`fablex_check`, `fablex_explain`, `fablex_api`, `fablex_doctor`,
//! `fablex_inspect`, `fablex_conflicts`, `fablex_mods_list`, `fablex_test`) directly to AI coding
//! assistants (Claude Code, Codex, Cursor, VS Code Copilot) without shell-scraping. With `--live`
//! it also has tools that act on the running game.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use fablex_formats::inspect_file;
use fablex_scene::{discover_mods_dir, SceneCheckOptions};
use fablex_script::lua_api;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{McpArgs, RunArgs, TestArgs};
use crate::codes;
use crate::commands::bisect::{load_disabled_mods, resolve_mods_dir};
use crate::commands::check::{load_pipeline_winners, open_game_files, run_check_pipeline_from};
use crate::commands::conflicts::analyze_conflicts;
use crate::commands::doctor::{inspect_install, DoctorOptions};
use crate::commands::live::{live_mods_dir, LiveTools};
use crate::commands::test::run_tests_report;

/// MCP protocol version advertised during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

/// Runs the line-delimited JSON-RPC 2.0 MCP server on stdio until EOF.
pub fn execute(args: &McpArgs) -> Result<(), String> {
    let mut live = args
        .live
        .then(|| live_mods_dir(args.game.as_deref()).map(LiveTools::new))
        .transpose()?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(stdin.lock(), stdout.lock(), live.as_mut())
}

/// Runs the MCP server over arbitrary buffered reader/writer streams (testable in-process).
pub fn serve_stdio<R: BufRead, W: Write>(reader: R, writer: W) -> Result<(), String> {
    serve(reader, writer, None)
}

fn serve(
    mut reader: impl BufRead,
    mut writer: impl Write,
    mut live: Option<&mut LiveTools>,
) -> Result<(), String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("failed reading MCP stdin: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
            Ok(req) => handle_request(req, live.as_deref_mut()),
            Err(err) => Some(JsonRpcResponse {
                jsonrpc: "2.0",
                id: Value::Null,
                result: None,
                error: Some(JsonRpcError {
                    code: -32700,
                    message: format!("Parse error: {err}"),
                }),
            }),
        };

        if let Some(resp) = response {
            let encoded = serde_json::to_string(&resp)
                .map_err(|e| format!("failed encoding MCP response: {e}"))?;
            writeln!(writer, "{encoded}")
                .and_then(|()| writer.flush())
                .map_err(|e| format!("failed writing MCP stdout: {e}"))?;
        }
    }
    Ok(())
}

fn handle_request(req: JsonRpcRequest, live: Option<&mut LiveTools>) -> Option<JsonRpcResponse> {
    // Notifications have no `id` and receive no response per JSON-RPC 2.0.
    let id = req.id?;

    match req.method.as_str() {
        "initialize" => Some(ok_response(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "fablex-mcp",
                    "version": crate::CLI_VERSION
                }
            }),
        )),
        "ping" => Some(ok_response(id, json!({}))),
        "tools/list" => {
            let mut tools = tool_definitions();
            if let (Some(_), Some(list)) = (live, tools.as_array_mut()) {
                list.extend(LiveTools::definitions());
            }
            Some(ok_response(id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let Some(name) = req.params.get("name").and_then(Value::as_str) else {
                return Some(err_response(id, -32602, "missing required params.name"));
            };
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = match live {
                Some(live) if name.starts_with("fablex_live_") => live.call(name, &arguments),
                _ => dispatch_tool(name, &arguments),
            };
            let (is_error, text) = match result {
                Ok(val) => {
                    let pretty = serde_json::to_string_pretty(&val)
                        .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
                    (false, pretty)
                }
                Err(msg) => (true, msg),
            };
            Some(ok_response(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }),
            ))
        }
        other => Some(err_response(
            id,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

fn ok_response(id: Value, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(result),
        error: None,
    }
}

fn err_response(id: Value, code: i32, message: &str) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.to_owned(),
        }),
    }
}

/// Ten minutes of play: enough for slow timers, while a call still ends.
const MAX_RUN_FRAMES: u64 = 36_000;

fn tool_definitions() -> Value {
    json!([
        {
            "name": "fablex_check",
            "description": "Validate a FableExtMods/ directory (manifests, load order, patches, Lua syntax, schemas, assets) and return structured JSON diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mods_dir": { "type": "string", "description": "Path to FableExtMods/ directory" },
                    "load_order": { "type": "string", "description": "Optional path to fablex_load_order.json" },
                    "game_build": { "type": "string", "description": "Optional SemVer game build for compatibility checks" },
                    "game": { "type": "string", "description": "Optional path to the installed game. Compares patches and files in assets/ with the game's own files (FX-W217, FX-W218, FX-W219)" }
                },
                "required": ["mods_dir"]
            }
        },
        {
            "name": "fablex_explain",
            "description": "Explain a FableExt FX-* diagnostic code (e.g. FX-E102, FX-E401) or list all codes when omitted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Optional FX-* code to look up" }
                }
            }
        },
        {
            "name": "fablex_api",
            "description": "Search the FableExt Lua 5.4 API reference (signatures, parameters, stability, descriptions) by function, class, or namespace substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional search query (e.g. 'fablex.input', 'set_health', 'pipeline')" }
                }
            }
        },
        {
            "name": "fablex_doctor",
            "description": "Run read-only FableExt installation diagnostics against a game or FableExtMods directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "game_dir": { "type": "string", "description": "Path to game installation directory" },
                    "mods_dir": { "type": "string", "description": "Optional override path to FableExtMods/" }
                }
            }
        },
        {
            "name": "fablex_inspect",
            "description": "Inspect a ForzaTech binary asset file (.bxml, .modelbin, .swatchbin, .pb, .materialbin, .shaderbin, .str, .zip, .slt) and return its detected format and summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the asset file" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "fablex_conflicts",
            "description": "Analyze a FableExtMods/ directory for declared manifest conflicts, VFS overrides, exclusive-path clashes, patch overlaps, pipeline collisions, and keybind collisions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mods_dir": { "type": "string", "description": "Path to FableExtMods/ directory" },
                    "load_order": { "type": "string", "description": "Optional path to fablex_load_order.json" },
                    "mod_id": { "type": "string", "description": "Optional mod_id to filter results" }
                },
                "required": ["mods_dir"]
            }
        },
        {
            "name": "fablex_mods_list",
            "description": "List installed mods in a FableExtMods/ directory with versions, enabled state, dependencies, conflicts, and tiers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mods_dir": { "type": "string", "description": "Path to FableExtMods/ or game directory" }
                },
                "required": ["mods_dir"]
            }
        },
        {
            "name": "fablex_test",
            "description": "Run offline Lua unit tests (tests/**/*.test.lua) for a mod folder or FableExtMods/ directory in an isolated mock host.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to a mod folder or FableExtMods/ directory" },
                    "filter": { "type": "string", "description": "Optional test case name substring filter" },
                    "allow_empty": { "type": "boolean", "description": "Treat 0 discovered test files as passing" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "fablex_run",
            "description": "Play a mod for a short session in the headless mock game (not the real game) and return its log and errors. `problems` has the file, line and call stack of each script error. Runs Lua in the sandbox; native plugins are not loaded.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to a mod folder or FableExtMods/ directory" },
                    "expect": { "type": "array", "items": { "type": "string" }, "description": "Fail unless each text appears in a log line" },
                    "frames": { "type": "integer", "minimum": 1, "maximum": MAX_RUN_FRAMES, "description": "Frames to play (default 120, 60 per second)" },
                    "save_reload": { "type": "boolean", "description": "Save and load once during the session, so on_save and on_load run" }
                },
                "required": ["path"]
            }
        }
    ])
}

fn dispatch_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "fablex_check" => {
            let mods_dir = required_str(args, "mods_dir")?;
            let mods_dir = PathBuf::from(mods_dir);
            let game = optional_path(args, "game")
                .map(|dir| open_game_files(&dir, &mods_dir))
                .transpose()?;
            let report = run_check_pipeline_from(
                &mods_dir,
                &SceneCheckOptions {
                    load_order_path: optional_path(args, "load_order"),
                    game_build: args
                        .get("game_build")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    pipeline_winners: load_pipeline_winners(&mods_dir),
                    ..SceneCheckOptions::default()
                },
                game.as_ref(),
            )?;
            serde_json::to_value(&report).map_err(|e| e.to_string())
        }
        "fablex_explain" => {
            if let Some(code) = args
                .get("code")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let help =
                    codes::lookup(code).ok_or_else(|| format!("unknown FX code '{code}'"))?;
                serde_json::to_value(help).map_err(|e| e.to_string())
            } else {
                serde_json::to_value(codes::CATALOG).map_err(|e| e.to_string())
            }
        }
        "fablex_api" => {
            let api = lua_api();
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match query {
                None => {
                    let namespaces: Vec<String> =
                        api.functions.iter().map(|f| f.path.clone()).collect();
                    Ok(json!({
                        "function_count": api.functions.len(),
                        "class_count": api.classes.len(),
                        "callback_count": api.callbacks.len(),
                        "functions": namespaces
                    }))
                }
                Some(q) => {
                    let q_lower = q.to_ascii_lowercase();
                    let q_clean = q_lower.trim_end_matches("()");
                    let functions: Vec<_> = api
                        .functions
                        .iter()
                        .filter(|f| {
                            f.path.to_ascii_lowercase().contains(q_clean)
                                || f.description.to_ascii_lowercase().contains(q_clean)
                        })
                        .collect();
                    let methods: Vec<_> = api
                        .classes
                        .iter()
                        .flat_map(|c| c.methods.iter())
                        .filter(|m| m.path.to_ascii_lowercase().contains(q_clean))
                        .collect();
                    let classes: Vec<_> = api
                        .classes
                        .iter()
                        .filter(|c| c.name.to_ascii_lowercase().contains(q_clean))
                        .collect();
                    let callbacks: Vec<_> = api
                        .callbacks
                        .iter()
                        .filter(|cb| cb.name.to_ascii_lowercase().contains(q_clean))
                        .collect();
                    Ok(json!({
                        "query": q,
                        "functions": functions,
                        "methods": methods,
                        "classes": classes,
                        "callbacks": callbacks
                    }))
                }
            }
        }
        "fablex_doctor" => {
            let opts = DoctorOptions {
                game_dir: optional_path(args, "game_dir"),
                mods_dir: optional_path(args, "mods_dir"),
                no_hash: true,
                ..DoctorOptions::default()
            };
            let report = inspect_install(&opts);
            serde_json::to_value(&report).map_err(|e| e.to_string())
        }
        "fablex_inspect" => {
            let path = PathBuf::from(required_str(args, "path")?);
            if !path.is_file() {
                return Err(format!("file '{}' does not exist", path.display()));
            }
            let insp = inspect_file(&path)
                .map_err(|e| format!("failed to inspect '{}': {e}", path.display()))?;
            Ok(json!({
                "path": path.display().to_string(),
                "inspection": format!("{insp:?}")
            }))
        }
        "fablex_conflicts" => {
            let mods_dir = PathBuf::from(required_str(args, "mods_dir")?);
            let load_order = optional_path(args, "load_order");
            let mod_id = args.get("mod_id").and_then(Value::as_str);
            let report = analyze_conflicts(&mods_dir, load_order.as_deref(), mod_id)?;
            serde_json::to_value(&report).map_err(|e| e.to_string())
        }
        "fablex_mods_list" => {
            let requested = PathBuf::from(required_str(args, "mods_dir")?);
            let mods_dir = resolve_mods_dir(Some(&requested))?;
            let (disabled, _has_lo) = load_disabled_mods(&mods_dir);
            let discovered = discover_mods_dir(&mods_dir).map_err(|d| format!("{d}: {}", d.why))?;
            let mods: Vec<Value> = discovered
                .candidates
                .into_iter()
                .map(|c| {
                    let m = c.manifest;
                    let enabled = !disabled.contains(&m.mod_id);
                    json!({
                        "mod_id": m.mod_id,
                        "name": m.name,
                        "version": m.version,
                        "enabled": enabled,
                        "dependencies": m.dependencies,
                        "conflicts": m.conflicts,
                        "load_before": m.load_before,
                        "load_after": m.load_after,
                        "dir": c.mod_dir.map(|p| p.display().to_string()),
                    })
                })
                .collect();
            Ok(json!({
                "mods_dir": mods_dir.display().to_string(),
                "count": mods.len(),
                "mods": mods
            }))
        }
        "fablex_test" => {
            let test_args = TestArgs {
                path: Some(PathBuf::from(required_str(args, "path")?)),
                filter: args
                    .get("filter")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                config_dir: None,
                allow_empty: args
                    .get("allow_empty")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                json: true,
            };
            let report = run_tests_report(&test_args)?;
            serde_json::to_value(&report).map_err(|e| e.to_string())
        }
        "fablex_run" => {
            let frames = match args.get("frames") {
                None | Some(Value::Null) => 120,
                Some(v) => v
                    .as_u64()
                    .filter(|f| (1..=MAX_RUN_FRAMES).contains(f))
                    .and_then(|f| u32::try_from(f).ok())
                    .ok_or_else(|| format!("'frames' must be from 1 to {MAX_RUN_FRAMES}"))?,
            };
            let expect = match args.get("expect") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|_| "'expect' must be a list of texts".to_owned())?,
            };
            crate::commands::run::run_report(&RunArgs {
                inputs: vec![PathBuf::from(required_str(args, "path")?)],
                frames,
                world_ready_frame: 1,
                expect,
                json: true,
                save_reload: args
                    .get("save_reload")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                no_plugins: true,
                ..RunArgs::default()
            })
        }
        unknown => Err(format!("unknown MCP tool '{unknown}'")),
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

fn optional_path(args: &Value, key: &str) -> Option<PathBuf> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_stdio_handles_initialize_list_explain_api_and_notifications() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"fablex_explain","arguments":{"code":"FX-E102"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"fablex_api","arguments":{"query":"fablex.input.on_keybind"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
            "\n",
        );

        let mut out = Vec::new();
        serve_stdio(io::Cursor::new(input.as_bytes()), &mut out).expect("serve_stdio");
        let text = String::from_utf8(out).expect("utf8");
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json line"))
            .collect();

        // 5 responses (notifications/initialized produces no response)
        assert_eq!(lines.len(), 5, "{text}");
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);

        assert_eq!(lines[1]["id"], 2);
        let tools = lines[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 9);

        assert_eq!(lines[2]["id"], 3);
        assert_eq!(lines[2]["result"]["isError"], false);
        let explain_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(explain_text.contains("FX-E102"), "{explain_text}");

        assert_eq!(lines[3]["id"], 4);
        assert_eq!(lines[3]["result"]["isError"], false);
        let api_text = lines[3]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(api_text.contains("fablex.input.on_keybind"), "{api_text}");

        assert_eq!(lines[4]["id"], 5);
        assert!(lines[4]["result"].is_object());
    }
}
