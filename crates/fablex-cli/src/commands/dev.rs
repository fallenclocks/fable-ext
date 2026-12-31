//! `fablex dev`: the edit-and-see loop in the real game.
//!
//! 1. Checks the mod together with everything else in `FableExtMods/`.
//! 2. Copies it to `FableExtMods/<mod_id>/` (the same files `fablex pack` would ship) and
//!    marks the copy with `.fablex-dev` so a later run knows it may overwrite it.
//! 3. Turns on `[dev] hot_reload` and `live_link` in `_config/fablex.toml`, so the game reloads
//!    Lua and config files when they change, and this command shows what the mod logs.
//! 4. Watches the mod folder: each save is copied over (the game then hot-reloads it) and
//!    checked again.
//!
//! `--stop` removes the copy and turns both off. Copying (not linking) works the same
//! on every Windows setup and never lets the game write into the author's source folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use fablex_bxml::game_files::GameFiles;
use fablex_scene::{CheckReport, ModManifest, SceneCheckOptions};

use crate::cli::DevArgs;
use crate::commands::check::{
    collect_files_sorted, load_pipeline_winners, open_game_files, print_human_report,
    run_check_pipeline_from, should_exclude_relative,
};
use crate::commands::live::{event_text, follow_log};

/// File that marks a `FableExtMods/<mod_id>/` folder as a `fablex dev` copy.
pub const DEV_MARKER: &str = ".fablex-dev";

/// Runs `fablex dev`. `Ok(false)` when the last check found errors (with `--once`).
pub fn execute(args: &DevArgs) -> Result<bool, String> {
    let game = match &args.game {
        Some(g) => g.clone(),
        None => std::env::var_os("FABLEX_GAME_DIR")
            .map(PathBuf::from)
            .ok_or("give the game folder with --game <folder> (or set FABLEX_GAME_DIR)")?,
    };
    let mods_dir = game.join("FableExtMods");
    if !mods_dir.is_dir() {
        return Err(format!(
            "{} has no FableExtMods folder: install FableExt into the game first, or check --game",
            game.display()
        ));
    }
    let manifest = read_manifest(&args.mod_dir)?;
    let target = mods_dir.join(&manifest.mod_id);

    if args.stop {
        stop(&target, &mods_dir)?;
        if args.json {
            let payload = serde_json::json!({
                "schema": "fablex.dev/1",
                "action": "stop",
                "ok": true,
                "mod_id": manifest.mod_id,
                "target": target.display().to_string(),
                "hot_reload_enabled": false,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "Removed {} and turned hot reload and the live link off.",
                target.display()
            );
        }
        return Ok(true);
    }

    claim_target(&target, &args.mod_dir, args.replace)?;
    let copied = sync_mod(&args.mod_dir, &target)?;
    let hot_reload_toggled = set_dev_switches(&mods_dir, true)?;
    let game_files = open_game_files(&game, &mods_dir)?;
    let check_report = check_with_game(&mods_dir, &game_files);
    let ok = match &check_report {
        Ok(rep) => rep.ok,
        Err(_) => false,
    };

    if args.json {
        let payload = serde_json::json!({
            "schema": "fablex.dev/1",
            "action": if args.once { "once" } else { "start" },
            "ok": ok,
            "mod_id": manifest.mod_id,
            "target": target.display().to_string(),
            "copied_files": copied,
            "hot_reload_enabled": true,
            "hot_reload_toggled": hot_reload_toggled,
            "check": check_report.as_ref().ok(),
            "check_error": check_report.as_ref().err(),
        });
        if args.once {
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
            );
            return Ok(ok);
        }
        println!(
            "{}",
            serde_json::to_string(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Copied {} file(s) of '{}' to {}",
            copied.len(),
            manifest.mod_id,
            target.display()
        );
        if hot_reload_toggled {
            println!("Turned on hot reload and the live link in FableExtMods/_config/fablex.toml (fablex dev --stop turns them off).");
        }
        match &check_report {
            Ok(rep) => print_human_report(rep),
            Err(e) => eprintln!("  check failed to run: {e}"),
        }
        if args.once {
            return Ok(ok);
        }
        println!(
            "Watching {} for changes. Start the game (or keep it running): Lua and config changes reload live. Ctrl+C to stop.",
            args.mod_dir.display()
        );
    }

    std::thread::spawn({
        let (mods_dir, mod_id, json) = (mods_dir.clone(), manifest.mod_id.clone(), args.json);
        move || {
            follow_log(&mods_dir, &mod_id, |event| match event {
                Some(event) if json => println!(
                    "{}",
                    serde_json::json!({"schema": "fablex.dev/1", "action": "game_log", "event": event})
                ),
                Some(event) => println!("  game {}", event_text(event)),
                None if json => {}
                None => println!("  connected to the running game; its log for this mod:"),
            });
        }
    });

    let interval = Duration::from_millis(args.interval_ms.max(50));
    let mut last = snapshot(&args.mod_dir);
    loop {
        std::thread::sleep(interval);
        let now = snapshot(&args.mod_dir);
        if now == last {
            continue;
        }
        last = now;
        match sync_mod(&args.mod_dir, &target) {
            Ok(changed) if changed.is_empty() => {}
            Ok(changed) => {
                if args.json {
                    let rep = check_with_game(&mods_dir, &game_files);
                    let event = serde_json::json!({
                        "schema": "fablex.dev/1",
                        "action": "update",
                        "ok": rep.as_ref().is_ok_and(|r| r.ok),
                        "mod_id": manifest.mod_id,
                        "updated_files": changed,
                        "check": rep.as_ref().ok(),
                        "check_error": rep.as_ref().err(),
                    });
                    if let Ok(line) = serde_json::to_string(&event) {
                        println!("{line}");
                    }
                } else {
                    for rel in &changed {
                        println!("  updated {rel}");
                    }
                    if changed.iter().any(|r| r.ends_with(".dll")) {
                        println!("  note: native plugins (.dll) load at game start; restart the game to use the new build.");
                    }
                    if changed.iter().any(|r| r == "manifest.json") {
                        println!(
                            "  note: manifest.json changes take effect at the next game start."
                        );
                    }
                    check(&mods_dir, &game_files);
                }
            }
            Err(e) => {
                if args.json {
                    let event = serde_json::json!({
                        "schema": "fablex.dev/1",
                        "action": "error",
                        "ok": false,
                        "error": e,
                    });
                    if let Ok(line) = serde_json::to_string(&event) {
                        println!("{line}");
                    }
                } else {
                    eprintln!("  error: {e}");
                }
            }
        }
    }
}

fn read_manifest(mod_dir: &Path) -> Result<ModManifest, String> {
    let path = mod_dir.join("manifest.json");
    if !path.is_file() {
        return Err(format!(
            "{} has no manifest.json: run fablex dev in your mod's folder, or pass it",
            mod_dir.display()
        ));
    }
    let fallback = mod_dir
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    ModManifest::from_file(&path, fallback.as_deref())
        .map_err(|d| format!("{}: {}", d.code, d.what))
}

fn check_with_game(mods_dir: &Path, game: &Arc<GameFiles>) -> Result<CheckReport, String> {
    let options = SceneCheckOptions {
        pipeline_winners: load_pipeline_winners(mods_dir),
        ..SceneCheckOptions::default()
    };
    run_check_pipeline_from(mods_dir, &options, Some(game))
}

fn check(mods_dir: &Path, game_files: &Arc<GameFiles>) -> bool {
    match check_with_game(mods_dir, game_files) {
        Ok(report) => {
            print_human_report(&report);
            report.ok
        }
        Err(e) => {
            eprintln!("  check failed to run: {e}");
            false
        }
    }
}

/// Refuses to overwrite a folder `fablex dev` did not create, unless `replace`.
fn claim_target(target: &Path, source: &Path, replace: bool) -> Result<(), String> {
    if let (Ok(a), Ok(b)) = (target.canonicalize(), source.canonicalize()) {
        if a == b {
            return Err(
                "your mod folder is already inside FableExtMods/: edit it there, and turn on hot reload with [dev] hot_reload = true in _config/fablex.toml"
                    .to_owned(),
            );
        }
    }
    if target.exists() && !target.join(DEV_MARKER).exists() {
        if !replace {
            return Err(format!(
                "{} already exists and was not made by fablex dev (an installed copy?). Remove it, disable it in your mod manager, or run again with --replace",
                target.display()
            ));
        }
        fs::remove_dir_all(target).map_err(|e| format!("remove {}: {e}", target.display()))?;
    }
    fs::create_dir_all(target).map_err(|e| format!("create {}: {e}", target.display()))?;
    fs::write(
        target.join(DEV_MARKER),
        "Made by `fablex dev`. It overwrites this folder; `fablex dev --stop` removes it.\n",
    )
    .map_err(|e| format!("write {DEV_MARKER}: {e}"))
}

fn stop(target: &Path, mods_dir: &Path) -> Result<(), String> {
    if target.exists() {
        if !target.join(DEV_MARKER).exists() {
            return Err(format!(
                "{} was not made by fablex dev; leaving it alone",
                target.display()
            ));
        }
        fs::remove_dir_all(target).map_err(|e| format!("remove {}: {e}", target.display()))?;
    }
    set_dev_switches(mods_dir, false)?;
    Ok(())
}

/// The files of a mod that get deployed: relative POSIX path -> absolute source path.
fn mod_files(mod_dir: &Path) -> BTreeMap<String, PathBuf> {
    collect_files_sorted(mod_dir)
        .into_iter()
        .filter_map(|abs| {
            let rel = abs.strip_prefix(mod_dir).ok()?.to_path_buf();
            if should_exclude_relative(&rel) || rel.as_os_str() == DEV_MARKER {
                return None;
            }
            let posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            Some((posix, abs))
        })
        .collect()
}

type Snapshot = BTreeMap<String, (u64, Option<SystemTime>)>;

fn snapshot(mod_dir: &Path) -> Snapshot {
    mod_files(mod_dir)
        .into_iter()
        .map(|(rel, abs)| {
            let meta = fs::metadata(&abs).ok();
            let len = meta.as_ref().map_or(0, std::fs::Metadata::len);
            (rel, (len, meta.and_then(|m| m.modified().ok())))
        })
        .collect()
}

/// Minimum file size (64 KiB) above which matching `(size, mtime)` metadata skips reading
/// payload bytes during `fablex dev` sync passes.
const LARGE_METADATA_SKIP_BYTES: u64 = 64 * 1024;

/// Compares two files in 64 KiB stack chunks without allocating full-file buffers.
fn files_equal_streaming(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::{ErrorKind, Read};

    let mut fa = fs::File::open(a)?;
    let mut fb = fs::File::open(b)?;
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let mut buf_a = [0u8; 64 * 1024];
    let mut buf_b = [0u8; 64 * 1024];
    loop {
        let mut read_a = 0usize;
        while read_a < buf_a.len() {
            match fa.read(&mut buf_a[read_a..]) {
                Ok(0) => break,
                Ok(n) => read_a += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        let mut read_b = 0usize;
        while read_b < read_a {
            match fb.read(&mut buf_b[read_b..read_a]) {
                Ok(0) => return Ok(false),
                Ok(n) => read_b += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if read_a == 0 {
            let mut extra = [0u8; 1];
            return match fb.read(&mut extra) {
                Ok(0) => Ok(true),
                Ok(_) => Ok(false),
                Err(e) if e.kind() == ErrorKind::Interrupted => Ok(false),
                Err(e) => Err(e),
            };
        }
        if buf_a[..read_a] != buf_b[..read_a] {
            return Ok(false);
        }
    }
}

/// Streams `src` into an adjacent temp file, stamps `src_mtime`, and renames atomically over
/// `dest` so the running game never reads a half-written file and multi-GB assets use 64 KiB RAM.
fn copy_file_streaming_atomic(
    src: &Path,
    dest: &Path,
    src_mtime: Option<SystemTime>,
) -> Result<(), String> {
    use std::io::Write;

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("fablex-dev-tmp");
    let copy_res = (|| -> std::io::Result<()> {
        let mut reader = fs::File::open(src)?;
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, fs::File::create(&tmp)?);
        std::io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        if let Some(mtime) = src_mtime {
            let _ = writer.get_ref().set_modified(mtime);
        }
        Ok(())
    })();
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    // Never delete `dest` first: if the game holds it open, a failed second rename would leave
    // the deployed mod without the file until the next save. Keep the old copy and report.
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("replace {}: {e}", dest.display()));
    }
    Ok(())
}

/// Makes `target` hold exactly the mod's deployable files. Returns the relative paths it
/// wrote or removed (empty when nothing changed). Unchanged large assets (>= 64 KiB) with
/// matching `(size, mtime)` skip disk reads completely; all other comparisons and copies
/// stream in 64 KiB chunks so multi-GB texture mods never spike memory.
pub fn sync_mod(mod_dir: &Path, target: &Path) -> Result<Vec<String>, String> {
    let files = mod_files(mod_dir);
    let mut changed = Vec::new();
    for (rel, abs) in &files {
        let dest = target.join(rel);
        let src_meta = fs::metadata(abs).map_err(|e| format!("stat {}: {e}", abs.display()))?;
        let src_len = src_meta.len();
        let src_mtime = src_meta.modified().ok();

        if let Ok(dst_meta) = fs::metadata(&dest) {
            if dst_meta.len() == src_len {
                if src_len >= LARGE_METADATA_SKIP_BYTES
                    && src_mtime.is_some()
                    && dst_meta.modified().ok() == src_mtime
                {
                    continue;
                }
                if files_equal_streaming(abs, &dest).unwrap_or(false) {
                    if let Some(mtime) = src_mtime {
                        if dst_meta.modified().ok() != Some(mtime) {
                            if let Ok(f) = fs::OpenOptions::new().write(true).open(&dest) {
                                let _ = f.set_modified(mtime);
                            }
                        }
                    }
                    continue;
                }
            }
        }

        copy_file_streaming_atomic(abs, &dest, src_mtime)?;
        changed.push(rel.clone());
    }
    for abs in collect_files_sorted(target) {
        let Ok(rel) = abs.strip_prefix(target) else {
            continue;
        };
        if rel.as_os_str() == DEV_MARKER {
            continue;
        }
        let posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if !files.contains_key(&posix) {
            fs::remove_file(&abs).map_err(|e| format!("remove {}: {e}", abs.display()))?;
            changed.push(posix);
        }
    }
    Ok(changed)
}

/// Sets `[dev] hot_reload` and `live_link` in `<mods_dir>/_config/fablex.toml`, keeping the rest
/// of the file (comments included). Returns true when the file changed.
pub fn set_dev_switches(mods_dir: &Path, on: bool) -> Result<bool, String> {
    let path = mods_dir.join("_config").join("fablex.toml");
    if on {
        // Before the game's first start there is no file yet, and FableExt writes its default
        // one, with the help text, only when it is missing.
        fablex_scene::ensure_default_fablex_toml(mods_dir)
            .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    let old = fs::read_to_string(&path).unwrap_or_default();
    let new = with_dev_switch(&with_dev_switch(&old, "live_link", on), "hot_reload", on);
    if new == old {
        return Ok(false);
    }
    fs::create_dir_all(path.parent().unwrap_or(mods_dir))
        .map_err(|e| format!("create _config: {e}"))?;
    fs::write(&path, new).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(true)
}

/// Text edit behind [`set_dev_switches`]: sets one switch under `[dev]`.
#[must_use]
pub fn with_dev_switch(text: &str, key: &str, on: bool) -> String {
    let value = if on { "true" } else { "false" };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let header = |l: &str| l.trim_start().starts_with('[');
    let dev_at = lines.iter().position(|l| l.trim() == "[dev]");
    match dev_at {
        Some(at) => {
            let end = lines[at + 1..]
                .iter()
                .position(|l| header(l))
                .map_or(lines.len(), |p| at + 1 + p);
            let key_at = (at + 1..end).find(|&i| {
                let t = lines[i].trim_start();
                t.strip_prefix(key)
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
            });
            match key_at {
                Some(i) => {
                    let current = lines[i]
                        .split('=')
                        .nth(1)
                        .unwrap_or("")
                        .split('#')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if current == value {
                        return text.to_owned();
                    }
                    lines[i] = format!("{key} = {value}");
                }
                None if !on => return text.to_owned(),
                None => lines.insert(at + 1, format!("{key} = {value}")),
            }
        }
        None if !on => return text.to_owned(),
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[dev]".to_owned());
            lines.push(format!("{key} = {value}"));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_hot_reload(text: &str, on: bool) -> String {
        with_dev_switch(text, "hot_reload", on)
    }

    #[test]
    fn before_the_first_start_the_settings_file_keeps_its_help_text() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(!set_dev_switches(tmp.path(), false).unwrap());
        assert!(!tmp.path().join("_config").exists());

        assert!(set_dev_switches(tmp.path(), true).unwrap());
        let text = fs::read_to_string(tmp.path().join("_config/fablex.toml")).unwrap();
        assert!(
            text.starts_with(fablex_scene::DEFAULT_FABLEX_TOML),
            "{text}"
        );
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(parsed["dev"]["hot_reload"].as_bool(), Some(true));
        assert_eq!(parsed["dev"]["live_link"].as_bool(), Some(true));
    }

    #[test]
    fn hot_reload_edit_keeps_the_rest_of_the_file() {
        assert_eq!(with_hot_reload("", true), "[dev]\nhot_reload = true\n");
        assert_eq!(with_hot_reload("", false), "");
        let base = "# mine\n[boot]\nallowed_exes = [\"Fable.exe\"]\n";
        assert_eq!(
            with_hot_reload(base, true),
            format!("{base}\n[dev]\nhot_reload = true\n")
        );
        let dev = "[dev]\n# comment\nhot_reload = false # off\nworld_ready_after_frames = 5\n[lua]\nhot_reload = 1\n";
        let on = with_hot_reload(dev, true);
        assert_eq!(
            on,
            "[dev]\n# comment\nhot_reload = true\nworld_ready_after_frames = 5\n[lua]\nhot_reload = 1\n"
        );
        assert_eq!(with_hot_reload(&on, true), on, "already on: unchanged");
        let off = with_hot_reload(&on, false);
        assert!(off.contains("[dev]\n# comment\nhot_reload = false\n"));
        assert_eq!(
            with_hot_reload("[dev]\nworld_ready_after_frames = 5\n", true),
            "[dev]\nhot_reload = true\nworld_ready_after_frames = 5\n"
        );
        // The result parses and says what we set.
        let parsed: toml::Value = toml::from_str(&on).unwrap();
        assert_eq!(parsed["dev"]["hot_reload"].as_bool(), Some(true));
    }
}
