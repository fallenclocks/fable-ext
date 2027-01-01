//! Individual installation diagnostic checks for `fablex doctor`.

use super::*;

/// Reads the PE `VS_FIXEDFILEINFO` file version (same method as the runtime's build probe).
#[must_use]
pub fn read_pe_file_version(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return None;
    }
    let key: Vec<u8> = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let read_u32 = |at: usize| -> Option<u32> {
        let s = bytes.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes(s.try_into().ok()?))
    };
    let mut from = 0;
    while let Some(rel) = bytes[from..]
        .windows(key.len())
        .position(|w| w == key.as_slice())
    {
        let key_at = from + rel;
        let sig_at = (key_at + key.len() + 3) & !3;
        if read_u32(sig_at) == Some(0xFEEF_04BD) {
            let ms = read_u32(sig_at + 8)?;
            let ls = read_u32(sig_at + 12)?;
            return Some(format!(
                "{}.{}.{}.{}",
                ms >> 16,
                ms & 0xFFFF,
                ls >> 16,
                ls & 0xFFFF
            ));
        }
        from = key_at + 2;
    }
    None
}

/// The ID table: which copy is used (the one bundled in the runtime zip or a separately
/// installed newer one, see [`fablex_addrlib::installed`]) and whether it knows this game
/// build.
pub(super) fn check_id_table(
    mods_dir: &Path,
    identity: Option<&ExeIdentity>,
    no_hash: bool,
    exe: ExeEvidence,
) -> DoctorCheck {
    use fablex_addrlib::{TableSource, BUNDLED_ID_TABLE_FILE, ID_TABLE_FILE};

    let selection = fablex_addrlib::select_installed_table(&mods_dir.join("_bin"));
    let Some((table, source, _)) = selection.table() else {
        if selection.candidates.is_empty() {
            return DoctorCheck::new(
                "id_table",
                Status::Warn,
                format!("FableExt's game-code table (_bin/{BUNDLED_ID_TABLE_FILE}) is missing"),
            )
            .detail("Mods that hook game code will be switched off; data, asset and most script mods still work.")
            .fix("Update FableExt, or install its runtime zip again: the table comes with it.")
            .code("FX-E304");
        }
        let mut c = DoctorCheck::new(
            "id_table",
            Status::Fail,
            "FableExt's game-code table is damaged",
        );
        for (cand, err) in selection.damaged() {
            c = c.detail(format!("_bin/{}: {err}", cand.source.file_name()));
        }
        return c
            .fix("Install the FableExt runtime zip again (and the separate ID table, if you use one), replacing the files.")
            .code("FX-E304");
    };

    let using = format!(
        "Using _bin/{} (table revision {}, {}).",
        source.file_name(),
        table.table_version,
        source.label()
    );
    let mut extra_details = vec![using];
    let mut extra_fixes = Vec::new();
    let mut invalid_sig = false;
    // Parts of a table from a newer FableExt that this build left out, plus Ed25519 signature state.
    if let Some(chosen) = selection.chosen() {
        match &chosen.signature {
            fablex_addrlib::SignatureStatus::Verified { key_fingerprint } => {
                extra_details.push(format!(
                    "_bin/{}: Ed25519 signature verified (trusted key {key_fingerprint}).",
                    source.file_name()
                ));
            }
            fablex_addrlib::SignatureStatus::Invalid(reason) => {
                invalid_sig = true;
                extra_details.push(format!(
                    "_bin/{}: detached Ed25519 signature check FAILED ({reason}).",
                    source.file_name()
                ));
                extra_fixes.push(format!(
                    "Re-download _bin/{} and its .sig file from the official FableExt release and verify SHA256SUMS.txt.",
                    source.file_name()
                ));
            }
            fablex_addrlib::SignatureStatus::UnverifiedNoTrustedKeys => {
                extra_details.push(format!(
                    "_bin/{}: detached .sig file present (no pinned release public keys configured in this build).",
                    source.file_name()
                ));
            }
            fablex_addrlib::SignatureStatus::Unsigned => {}
        }
        for line in chosen.notes.log_lines() {
            extra_details.push(format!("_bin/{}: {line}", source.file_name()));
        }
    }
    for (cand, older) in selection.superseded() {
        if cand.source == TableSource::Standalone {
            extra_details.push(format!(
                "An older separately installed table (_bin/{ID_TABLE_FILE}, revision {}) is ignored because FableExt's own table is newer. You can remove it.",
                older.table_version
            ));
        }
    }
    let mut damaged = false;
    for (cand, err) in selection.damaged() {
        damaged = true;
        extra_details.push(format!(
            "_bin/{} is damaged and was skipped: {err}",
            cand.source.file_name()
        ));
        extra_fixes.push(format!(
            "Download the ID table again and replace _bin/{}.",
            cand.source.file_name()
        ));
    }
    let finish = |mut c: DoctorCheck| {
        for d in &extra_details {
            c = c.detail(d.clone());
        }
        for f in &extra_fixes {
            c = c.fix(f.clone());
        }
        if invalid_sig {
            c.status = Status::Fail;
        } else if damaged && c.status == Status::Ok {
            c.status = Status::Warn;
        }
        c
    };

    let Some(sha) = identity.and_then(|i| i.sha256.as_deref()) else {
        let mut c = DoctorCheck::new(
            "id_table",
            Status::Info,
            format!(
                "Game-code table revision {} loaded; could not compare it with your game",
                table.table_version
            ),
        );
        if no_hash {
            c = c.detail("Skipped because of --no-hash.");
        } else if exe == ExeEvidence::NotAProgram {
            c = c.detail("The game's .exe is not a working program (see above).");
        }
        return finish(c);
    };
    if let Some(build) = table.builds.get(sha) {
        let label = if build.exe_version.is_empty() {
            build
                .steam_build_id
                .map_or_else(|| "this build".to_owned(), |b| format!("Steam build {b}"))
        } else {
            build.exe_version.clone()
        };
        return finish(DoctorCheck::new(
            "id_table",
            Status::Ok,
            format!(
                "Your game version ({label}) is supported by this FableExt (table revision {})",
                table.table_version
            ),
        ));
    }
    let mut c = DoctorCheck::new(
        "id_table",
        Status::Warn,
        if exe == ExeEvidence::Unconfirmed {
            "FableExt's game-code table does not know this program (it may not be the game, see above)"
        } else {
            "Your game version is newer (or older) than FableExt's game-code table knows about"
        },
    )
    .detail("FableExt will search for the game code it needs. Most mods keep working; any that need code it cannot find are switched off, and the log says which.")
    .fix("Install the newest ID table for your game version (a small separate download on Nexus and GitHub; it overrides the one bundled with FableExt), or update FableExt. See https://fablex.dev/getting-started/game-updates/")
    .code("FX-E302")
    .code("FX-E304");
    if let Some((_, latest)) = table.latest_build() {
        if !latest.exe_version.is_empty() {
            c = c.detail(format!(
                "Newest game version in the table: {}",
                latest.exe_version
            ));
        }
    }
    finish(c)
}

// ---------------------------------------------------------------------------------------
// Things next to the game.

pub(super) fn check_anti_cheat(game_dir: &Path) -> Option<DoctorCheck> {
    let hits: Vec<String> = ["EasyAntiCheat", "BattlEye"]
        .iter()
        .filter(|n| game_dir.join(n).is_dir())
        .map(|n| (*n).to_owned())
        .chain(
            ["start_protected_game.exe", "EasyAntiCheat_EOS_Setup.exe"]
                .iter()
                .filter_map(|n| find_file_ci(game_dir, n).map(|_| (*n).to_owned())),
        )
        .collect();
    if hits.is_empty() {
        return None;
    }
    Some(
        DoctorCheck::new("anti_cheat", Status::Info, "Anti-cheat files are installed with the game")
            .detail(format!("Found: {}", hits.join(", ")))
            .detail("That is fine while anti-cheat is not running. If it runs, FableExt switches itself off.")
            .fix("Play offline / single-player.")
            .code("FX-W503")
            .code("FX-E503"),
    )
}

pub(super) fn check_other_wrappers(game_dir: &Path) -> Option<DoctorCheck> {
    let mut hits: Vec<String> = OTHER_WRAPPERS
        .iter()
        .filter_map(|n| find_file_ci(game_dir, n).map(|p| exe_label(Some(&p))))
        .collect();
    hits.extend(
        list_dir(game_dir)
            .into_iter()
            .filter(|p| p.is_file() && file_name_lower(p).ends_with(".asi"))
            .map(|p| exe_label(Some(&p))),
    );
    if hits.is_empty() {
        return None;
    }
    Some(
        DoctorCheck::new(
            "other_wrappers",
            Status::Info,
            "Other mods that hook the game are installed",
        )
        .detail(format!("Found: {}", hits.join(", ")))
        .detail("These usually work with FableExt (for example ReShade as dxgi.dll).")
        .fix("If the game crashes on start or FableExt's log stops early, move these out of the game folder and try again."),
    )
}

// ---------------------------------------------------------------------------------------
// Mods.

pub(super) fn looks_like_mod_content(dir: &Path) -> bool {
    ["scripts", "assets", "patches", "plugins"]
        .iter()
        .any(|d| dir.join(d).is_dir())
}

pub(super) fn find_manifest_below(dir: &Path, depth: u8) -> Option<PathBuf> {
    for sub in list_dir(dir).into_iter().filter(|p| p.is_dir()) {
        if sub.join("manifest.json").is_file() {
            return Some(sub);
        }
        if depth > 1 {
            if let Some(found) = find_manifest_below(&sub, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

pub(super) fn read_mod_id(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(dir.join("manifest.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("mod_id")?.as_str().map(str::to_owned)
}

pub(super) fn rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

pub(super) fn check_mod_layout(game_dir: &Path, mods_dir: &Path) -> DoctorCheck {
    let mut problems: Vec<(String, String)> = Vec::new(); // (what, fix)
    let mut mod_count = 0usize;
    let mut folder_of: BTreeMap<String, String> = BTreeMap::new();

    for entry in list_dir(mods_dir) {
        let name = entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if entry.is_file() {
            let lower = name.to_ascii_lowercase();
            if lower == "manifest.json" || lower.ends_with(".lua") || lower.ends_with(".patch.json")
            {
                problems.push((
                    format!("A mod's files ({name}) were unpacked straight into FableExtMods."),
                    "Each mod needs its own folder: FableExtMods/<mod_id>/manifest.json. Reinstall the mod with your mod manager, or with `fablex install` and its download.".to_owned(),
                ));
            } else if [".zip", ".7z", ".rar"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            {
                problems.push((
                    format!("{name} is still packed, so FableExt does not see the mod in it."),
                    format!("Unpack {name} so that FableExtMods/<mod_id>/manifest.json exists, then delete the archive. If the mod already works, just delete the archive."),
                ));
            }
            continue;
        }
        if is_reserved_mods_entry(&name) {
            continue;
        }
        if name.eq_ignore_ascii_case("FableExtMods") {
            problems.push((
                "There is a FableExtMods folder inside FableExtMods.".to_owned(),
                "Move everything from the inner FableExtMods folder up one level, then delete the empty inner folder.".to_owned(),
            ));
            continue;
        }
        if entry.join("manifest.json").is_file() {
            mod_count += 1;
            if let Some(id) = read_mod_id(&entry) {
                if let Some(other) = folder_of.insert(id.clone(), name.clone()) {
                    problems.push((
                        format!("The mod \"{id}\" is installed twice, in the folders \"{other}\" and \"{name}\". Only the newer one is used."),
                        format!("Delete the older of the two folders (\"{other}\" or \"{name}\") from FableExtMods."),
                    ));
                }
            }
            continue;
        }
        if let Some(inner) = find_manifest_below(&entry, 2) {
            let inner_name = read_mod_id(&inner).unwrap_or_else(|| exe_label(Some(&inner)));
            problems.push((
                format!(
                    "\"{name}\" is one folder too deep: its manifest.json is in {}.",
                    rel(mods_dir, &inner)
                ),
                format!(
                    "Move the folder {} so it sits directly in FableExtMods as FableExtMods/{inner_name}/, then delete the empty \"{name}\" folder.",
                    rel(mods_dir, &inner)
                ),
            ));
        } else if looks_like_mod_content(&entry) {
            problems.push((
                format!("\"{name}\" looks like a mod but has no manifest.json."),
                "Reinstall the mod; its download may be incomplete or meant for a different tool."
                    .to_owned(),
            ));
        }
    }

    for entry in list_dir(game_dir).into_iter().filter(|p| p.is_dir()) {
        if is_named(&entry, "FableExtMods") {
            continue;
        }
        if let Some(id) = read_mod_id(&entry) {
            problems.push((
                format!("The mod \"{id}\" is in the game folder instead of FableExtMods."),
                format!("Move {} into FableExtMods/.", rel(game_dir, &entry)),
            ));
        }
    }

    if problems.is_empty() {
        let title = match mod_count {
            0 => "No mods installed in FableExtMods yet".to_owned(),
            1 => "1 mod is installed in the right place".to_owned(),
            n => format!("{n} mods are installed in the right place"),
        };
        return DoctorCheck::new(
            "mod_layout",
            if mod_count == 0 {
                Status::Info
            } else {
                Status::Ok
            },
            title,
        );
    }
    let mut c = DoctorCheck::new(
        "mod_layout",
        Status::Fail,
        format!("{} mod(s) are installed in the wrong place", problems.len()),
    )
    .code("FX-E101");
    for (what, fix) in problems {
        c = c.detail(what).fix(fix);
    }
    c
}

/// Warns about installed mods that `fablex_load_order.json` does not list: the game then never
/// loads them, and says nothing. `None` when there is no such mod.
pub(super) fn check_load_order(mods_dir: &Path, manager: ModManager) -> Option<DoctorCheck> {
    if manager == ModManager::Mo2 {
        return None;
    }
    let order = fs::read_to_string(mods_dir.join("fablex_load_order.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<LoadOrderFile>(&raw).ok())?;
    let (disabled, _) = crate::commands::bisect::load_disabled_mods(mods_dir);
    let unlisted: BTreeSet<String> = list_dir(mods_dir)
        .iter()
        .filter(|dir| !is_reserved_mods_entry(&file_name_lower(dir)))
        .filter_map(|dir| read_mod_id(dir))
        .filter(|id| !disabled.contains(id) && !order.mods.iter().any(|m| &m.mod_id == id))
        .collect();
    if unlisted.is_empty() {
        return None;
    }
    let names = unlisted.into_iter().collect::<Vec<_>>();
    let c = DoctorCheck::new(
        "load_order",
        Status::Warn,
        format!(
            "{} installed mod(s) are not in the load order, so the game does not load them",
            names.len()
        ),
    )
    .detail(format!(
        "Not listed in fablex_load_order.json: {}",
        names.join(", ")
    ));
    Some(match order.generated_by.as_str() {
        "mo2" => c.fix("Install the mod in Mod Organizer 2 instead of copying it into FableExtMods."),
        "vortex" => c.fix("Install the mod in Vortex instead of copying it into FableExtMods, then click Deploy Mods."),
        _ => c.fix("Delete FableExtMods/fablex_load_order.json. FableExt then orders all installed mods itself."),
    })
}

/// One `files[]` entry of Vortex's `vortex.deployment*.json` manifest.
#[derive(Debug, Deserialize)]
pub(super) struct VortexFile {
    #[serde(rename = "relPath")]
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct VortexManifest {
    #[serde(default)]
    files: Vec<VortexFile>,
    #[serde(default, rename = "deploymentMethod")]
    deployment_method: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LoadOrderEntry {
    mod_id: String,
    #[serde(default = "yes")]
    enabled: bool,
}

pub(super) fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(super) struct LoadOrderFile {
    #[serde(default)]
    generated_by: String,
    #[serde(default)]
    mods: Vec<LoadOrderEntry>,
}

pub(super) fn check_mod_manager(
    game_dir: &Path,
    mods_dir: &Path,
    manager: ModManager,
) -> DoctorCheck {
    let mut c = DoctorCheck::new(
        "mod_manager",
        Status::Ok,
        "Mod manager deployment looks right",
    );
    let mut what = Vec::new();

    // Vortex writes a deployment manifest into each folder it deploys to.
    let mut vortex_seen = false;
    for dir in [mods_dir, game_dir] {
        for p in list_dir(dir) {
            let n = file_name_lower(&p);
            if !(n.starts_with("vortex.deployment") && n.ends_with(".json")) {
                continue;
            }
            vortex_seen = true;
            let Some(manifest) = fs::read_to_string(&p)
                .ok()
                .and_then(|raw| serde_json::from_str::<VortexManifest>(&raw).ok())
            else {
                continue;
            };
            let missing: Vec<&str> = manifest
                .files
                .iter()
                .filter(|f| !dir.join(&f.rel_path).exists())
                .map(|f| f.rel_path.as_str())
                .collect();
            what.push(format!(
                "Vortex deployed {} file(s) to {}{}.",
                manifest.files.len(),
                if dir == mods_dir {
                    "FableExtMods"
                } else {
                    "the game folder"
                },
                manifest
                    .deployment_method
                    .as_deref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default()
            ));
            if !missing.is_empty() {
                c.status = Status::Warn;
                c.title = format!("{} file(s) Vortex deployed are gone", missing.len());
                c = c
                    .detail(format!(
                        "Missing, for example: {}",
                        missing.iter().take(3).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Open Vortex and click Deploy Mods. If files keep vanishing, check your antivirus.");
            }
        }
    }

    // MO2's files only exist inside its virtual folder, i.e. while the game runs from MO2.
    let load_order = fs::read_to_string(mods_dir.join("fablex_load_order.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<LoadOrderFile>(&raw).ok());
    if let Some(lo) = load_order {
        let from_mo2 = lo.generated_by == "mo2" || manager == ModManager::Mo2;
        if from_mo2 {
            what.push("The load order was written by Mod Organizer 2.".to_owned());
        }
        let missing: Vec<&str> = lo
            .mods
            .iter()
            .filter(|m| m.enabled && !mods_dir.join(&m.mod_id).join("manifest.json").is_file())
            .map(|m| m.mod_id.as_str())
            .collect();
        if !missing.is_empty() && manager != ModManager::Mo2 {
            c.status = c.status.max(Status::Warn);
            if from_mo2 {
                c.title = "Mods from Mod Organizer 2 are only there when the game starts from MO2"
                    .to_owned();
                c = c
                    .detail(format!(
                        "{} enabled mod(s) are not on disk outside MO2, e.g. {}.",
                        missing.len(),
                        missing.iter().take(3).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Start the game with MO2's Run button, not from Steam or a desktop shortcut.");
            } else {
                c.title = format!(
                    "{} enabled mod(s) in the load order are not installed",
                    missing.len()
                );
                c = c
                    .detail(format!(
                        "Missing: {}",
                        missing.iter().take(5).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Deploy again from your mod manager, or delete FableExtMods/fablex_load_order.json to let FableExt order mods itself.");
            }
        }
    }
    if manager == ModManager::Mo2 {
        what.push("Running for Mod Organizer 2: mod files live in MO2's virtual folder, so mod checks happen in MO2's own Problems list.".to_owned());
    }
    if what.is_empty() && !vortex_seen {
        c.status = Status::Info;
        c.title =
            "No mod manager deployment found (mods installed by hand, or none yet)".to_owned();
        c = c
            .fix("Mod Organizer 2 with the FableExt plugin is the easiest way to install and remove mods. Without a mod manager, use `fablex install <mod.zip>`. Vortex works once it supports Fable.");
    }
    for w in what {
        c = c.detail(w);
    }
    c
}

pub(super) fn check_mods(
    mods_dir: &Path,
    game_version: Option<&str>,
    manager: ModManager,
) -> DoctorCheck {
    if manager == ModManager::Mo2 {
        return DoctorCheck::new(
            "mods",
            Status::Info,
            "Mod checks are shown in MO2's Problems list (the mod files only exist inside MO2)",
        );
    }
    if !mods_dir.is_dir() {
        return DoctorCheck::new(
            "mods",
            Status::Info,
            "No FableExtMods folder, so no mods to check",
        );
    }
    let report = match crate::commands::check::run_player_check_pipeline(mods_dir, game_version) {
        Ok(r) => r,
        Err(e) => {
            return DoctorCheck::new("mods", Status::Warn, "Could not check the installed mods")
                .detail(e);
        }
    };
    let s = &report.summary;
    if s.errors == 0 && s.warnings == 0 {
        return DoctorCheck::new(
            "mods",
            Status::Ok,
            format!(
                "Mods check out: no conflicts or missing requirements ({} loaded)",
                report.load_order.len()
            ),
        );
    }
    let mut c = DoctorCheck::new(
        "mods",
        if s.errors > 0 {
            Status::Fail
        } else {
            Status::Warn
        },
        format!(
            "{} mod problem(s), {} warning(s); FableExt will switch off the broken mods",
            s.errors, s.warnings
        ),
    );
    let mut fixes = BTreeSet::new();
    let shown = report
        .diagnostics
        .iter()
        .filter(|d| d.severity != fablex_scene::Severity::Info);
    for (i, d) in shown.enumerate() {
        if i >= 12 {
            c = c.detail("... run `fablex check FableExtMods` for the full list.");
            break;
        }
        let code = d.code.as_str();
        let mods = if d.mods.is_empty() {
            String::new()
        } else {
            format!(" [{}]", d.mods.join(", "))
        };
        let plain = codes::lookup(code).map_or("", |h| h.title);
        c = c.detail(format!("{code}{mods}: {plain}. {}", d.what));
        // For these codes the check knows which mod to install, update or switch on.
        let step = if matches!(code, "FX-E102" | "FX-E110") {
            Some(d.how_to_fix.as_str())
        } else {
            codes::lookup(code).and_then(|h| h.player_steps.first().copied())
        };
        if let Some(step) = step {
            if fixes.insert((code, step)) {
                c = c.fix(format!("{code}: {step}"));
            }
        }
        c = c.code(code);
    }
    c
}

// ---------------------------------------------------------------------------------------
// Native mods and co-saves.

/// DLLs anywhere in a mod folder (bounded depth), as paths relative to the mod.
pub(super) fn native_dlls(mod_dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: u8, out: &mut Vec<String>) {
        if depth > 4 || out.len() >= 16 {
            return;
        }
        for p in list_dir(dir) {
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                walk(base, &p, depth + 1, out);
            } else if meta.is_file() && file_name_lower(&p).ends_with(".dll") {
                out.push(rel(base, &p));
            }
        }
    }
    let mut out = Vec::new();
    walk(mod_dir, mod_dir, 0, &mut out);
    out.sort();
    out
}

/// Lists the mods that ship native DLLs: they run with full trust, unlike Lua mods.
/// Inspects every installed mod's trust level (`native`, `game memory access`, or `sandboxed`, `#281`).
pub(super) fn check_native_mods(mods_dir: &Path, manager: ModManager) -> DoctorCheck {
    if manager == ModManager::Mo2 {
        return DoctorCheck::new(
            "native_mods",
            Status::Info,
            "Native (DLL) and game-memory-access mods are not listed here under MO2 (the mod files only exist inside MO2)",
        );
    }
    let mut native = Vec::new();
    let mut game_memory_access = Vec::new();
    let mut sandboxed = Vec::new();
    for dir in list_dir(mods_dir) {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !dir.is_dir() || is_reserved_mods_entry(&name) {
            continue;
        }
        let manifest_val = fs::read_to_string(dir.join("manifest.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let mod_id = manifest_val
            .as_ref()
            .and_then(|v| v.get("mod_id").and_then(serde_json::Value::as_str))
            .map(str::to_owned)
            .unwrap_or(name);
        let dlls = native_dlls(&dir);
        let manifest_has_plugins = manifest_val
            .as_ref()
            .and_then(|v| v.get("tiers"))
            .and_then(|t| t.get("plugins"))
            .and_then(serde_json::Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let requires_ids: Vec<String> = manifest_val
            .as_ref()
            .and_then(|v| v.get("requires_ids"))
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        if !dlls.is_empty() || manifest_has_plugins {
            native.push((mod_id, dlls));
        } else if !requires_ids.is_empty() {
            game_memory_access.push((mod_id, requires_ids));
        } else if dir.join("manifest.json").is_file() {
            sandboxed.push(mod_id);
        }
    }
    if native.is_empty() && game_memory_access.is_empty() {
        return DoctorCheck::new(
            "native_mods",
            Status::Ok,
            "No native (DLL) or game-memory-access mods installed: every mod is sandboxed",
        );
    }

    let mut summary_parts = Vec::new();
    if !native.is_empty() {
        let names = native
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        summary_parts.push(format!(
            "{} native mod(s) with the same access as the game: {names}",
            native.len()
        ));
    }
    if !game_memory_access.is_empty() {
        let names = game_memory_access
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        summary_parts.push(format!(
            "{} Lua mod(s) with game memory access (requires_ids): {names}",
            game_memory_access.len()
        ));
    }
    let mut c = DoctorCheck::new("native_mods", Status::Info, summary_parts.join("; "))
        .detail("Trust levels: native (same OS access as the game), game memory access (Lua with requires_ids; files/programs/network stay closed, but can hook functions and write game memory), sandboxed (data-only or Lua without requires_ids).");
    for (id, dlls) in &native {
        let suffix = if dlls.is_empty() {
            "declared in manifest tiers.plugins".to_owned()
        } else {
            dlls.join(", ")
        };
        c = c.detail(format!("native: {id} ({suffix})"));
    }
    for (id, ids) in &game_memory_access {
        c = c.detail(format!(
            "game memory access: {id} (requires_ids: {})",
            ids.join(", ")
        ));
    }
    if !sandboxed.is_empty() {
        c = c.detail(format!("sandboxed: {}", sandboxed.join(", ")));
    }
    c.fix("Only install native mods and game-memory-access mods from authors you trust, and check the Nexus page's virus scan. Remove any you don't recognize.")
}

/// Inspects every native plugin DLL's PE64 import table for missing dependencies (`#280`).
pub(super) fn check_native_dll_deps(
    game_dir: &Path,
    mods_dir: &Path,
    manager: ModManager,
) -> Option<DoctorCheck> {
    if manager == ModManager::Mo2 || !mods_dir.is_dir() {
        return None;
    }
    let mut missing_items: Vec<(String, String, fablex_scene::dll_deps::MissingDll)> = Vec::new();
    let mut needs_vc_redist = false;
    for dir in list_dir(mods_dir) {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !dir.is_dir() || is_reserved_mods_entry(&name) {
            continue;
        }
        let mod_id = read_mod_id(&dir).unwrap_or(name);
        for rel_dll in native_dlls(&dir) {
            let full_dll = dir.join(&rel_dll);
            let rep = fablex_scene::dll_deps::check_plugin_dependencies(&full_dll, &[game_dir]);
            for miss in rep.missing {
                if fablex_scene::dll_deps::is_dynamic_vc_runtime(&miss.name) {
                    needs_vc_redist = true;
                }
                missing_items.push((mod_id.clone(), rel_dll.clone(), miss));
            }
        }
    }
    if missing_items.is_empty() {
        return None;
    }
    let mut c = DoctorCheck::new(
        "native_dll_deps",
        Status::Fail,
        format!(
            "{} missing DLL dependency(ies) needed by native plugin mods",
            missing_items.len()
        ),
    )
    .code("FX-E406");
    for (mod_id, rel_dll, miss) in missing_items.iter().take(16) {
        let hint = miss.hint.map(|h| format!(" — {h}")).unwrap_or_default();
        c = c.detail(format!("{mod_id} ({rel_dll}): missing {}{hint}", miss.name));
    }
    if needs_vc_redist {
        c = c.fix("Install the Microsoft Visual C++ 2015-2022 Redistributable (x64) from Microsoft, or ask the mod author to rebuild with static CRT (/MT).");
    }
    c = c.fix("Reinstall the mod and make sure any helper DLLs it ships sit next to its plugin DLL in the mod's plugins/ folder.");
    Some(c)
}

/// Warns about game saves whose contents belong to no co-save, as happens when Steam Cloud
/// brings a newer save from another PC. `None` without co-saves.
pub(super) fn check_cosave_sync(mods_dir: &Path) -> Option<DoctorCheck> {
    let cosaves = fablex_sdk::CoSaveFolder::new(mods_dir).cosaves();
    let known: BTreeSet<fablex_sdk::SaveHash> = cosaves
        .iter()
        .filter_map(|cosave| fablex_sdk::CoSaveStore::read_header_from_file(cosave).ok())
        .filter_map(|header| header.save_hash)
        .collect();
    let mut checked = 0usize;
    let mut stale: Vec<(String, String)> = Vec::new();
    for cosave in &cosaves {
        let Some(save) = fablex_sdk::CoSaveFolder::save_of(cosave) else {
            continue;
        };
        let Ok(hash) = fablex_sdk::hash_file_sha256(&save) else {
            continue; // The game deleted the save.
        };
        checked += 1;
        if !known.contains(&hash) {
            let name = |path: &Path| path.file_name().map(|n| n.to_string_lossy().into_owned());
            stale.push((
                name(&save).unwrap_or_default(),
                name(cosave).unwrap_or_default(),
            ));
        }
    }
    if checked == 0 {
        return None;
    }
    if stale.is_empty() {
        return Some(DoctorCheck::new(
            "cosave_sync",
            Status::Ok,
            format!("Co-saves match their saves ({checked} checked)"),
        ));
    }
    stale.sort();
    let mut c = DoctorCheck::new(
        "cosave_sync",
        Status::Warn,
        format!(
            "{} save(s) do not match their FableExt co-save, so mod data in them is from an older point",
            stale.len()
        ),
    )
    .detail("This happens when Steam Cloud brings a save from another PC but not its co-save, or when the game saved while FableExt was off.");
    for (s, cs) in stale.iter().take(8) {
        c = c.detail(format!("{s} (co-save: {cs})"));
    }
    Some(
        c.fix("Playing on two PCs? Copy the folder FableExtMods/_saves too. Steam Cloud does not sync it.")
            .fix("Otherwise load the save and save again: mods carry on from the older data."),
    )
}

// ---------------------------------------------------------------------------------------
// Logs and crash reports.

/// One line of `_runtime/logs/fablex.jsonl` (only the fields we read).
#[derive(Debug, Deserialize)]
pub(super) struct LogLine {
    #[serde(default)]
    code: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    mods: Vec<String>,
}

/// Reads at most the last `max` bytes of a file, starting at a line boundary.
pub(super) fn read_tail(path: &Path, max: u64) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some(if start > 0 {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_default()
    } else {
        text
    })
}

pub(super) fn age_text(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = SystemTime::now().duration_since(modified).ok()?.as_secs();
    Some(format_age_secs(secs))
}

pub(super) fn format_age_secs(secs: u64) -> String {
    match secs {
        0..=119 => "just now".to_owned(),
        120..=7199 => format!("{} minutes ago", secs / 60),
        7200..=172_799 => format!("{} hours ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

pub(super) fn age_from_unix_secs(ts_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if ts_unix == 0 || ts_unix > now {
        return format!("unix {ts_unix}");
    }
    format_age_secs(now.saturating_sub(ts_unix))
}

/// Parsed one-line proxy breadcrumb (`_runtime/logs/proxy_boot.txt`, `#276`).
#[derive(Debug, Clone, Serialize)]
pub(super) struct ParsedProxyBreadcrumb {
    ts_unix: u64,
    boot_path: String,
    load_err: u32,
    bootstrap_found: bool,
    bootstrap_rc: String,
    core_path: String,
}

pub(super) fn parse_proxy_breadcrumb(text: &str) -> Option<ParsedProxyBreadcrumb> {
    let line = text.lines().next()?.trim();
    let (head, core_path) = line.split_once(" core_path=")?;
    let mut ts_unix: Option<u64> = None;
    let mut boot_path: Option<String> = None;
    let mut load_err: Option<u32> = None;
    let mut bootstrap_found: Option<bool> = None;
    let mut bootstrap_rc: Option<String> = None;
    for part in head.split_ascii_whitespace() {
        let (k, v) = part.split_once('=')?;
        match k {
            "ts_unix" => ts_unix = v.parse().ok(),
            "boot_path" => boot_path = Some(v.to_owned()),
            "load_err" => load_err = v.parse().ok(),
            "bootstrap_found" => {
                bootstrap_found = match v {
                    "0" => Some(false),
                    "1" => Some(true),
                    _ => None,
                };
            }
            "bootstrap_rc" => bootstrap_rc = Some(v.to_owned()),
            _ => {}
        }
    }
    Some(ParsedProxyBreadcrumb {
        ts_unix: ts_unix?,
        boot_path: boot_path?,
        load_err: load_err?,
        bootstrap_found: bootstrap_found?,
        bootstrap_rc: bootstrap_rc?,
        core_path: core_path.to_owned(),
    })
}

pub(super) const fn explain_win32_load_error(code: u32) -> &'static str {
    match code {
        0 => "loaded cleanly",
        2 => "the core DLL file was not found",
        3 => "the folder containing the core DLL was not found",
        5 => "access denied (check folder permissions or antivirus)",
        126 => "a DLL it needs is missing (or fablex_core.dll itself is missing)",
        127 => "a required exported procedure was not found",
        193 => "the file is not a valid 64-bit Windows DLL",
        225 => "removed as malware by antivirus software",
        4551 => "blocked by a Windows code integrity policy such as Smart App Control",
        _ => "Windows refused to load the core DLL",
    }
}

/// Summary of the last completed Stage 1 boot (`_runtime/logs/last_boot.json`, `#276` / `#277`).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct DoctorLastBoot {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    ts_unix: u64,
    #[serde(default)]
    fablex_version: String,
    #[serde(default)]
    fablex_commit: Option<String>,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    exe: String,
    #[serde(default)]
    game_version: Option<String>,
    #[serde(default)]
    stage1_trigger: String,
    #[serde(default)]
    safe_mode: String,
    #[serde(default)]
    boot_loop_guarded: bool,
    #[serde(default)]
    boot_loop_unfinished_starts: u32,
    #[serde(default)]
    loaded_mods: Vec<String>,
    #[serde(default)]
    disabled_mods: BTreeMap<String, Vec<String>>,
}

/// Returns the blamed mod ID from the newest crash report zip, if any (`#277`).
pub(super) fn latest_crash_blamed_mod(mods_dir: &Path) -> Option<String> {
    let dir = mods_dir.join("_runtime").join("crash_reports");
    let mut zips: Vec<(SystemTime, PathBuf)> = list_dir(&dir)
        .into_iter()
        .filter(|p| {
            let n = file_name_lower(p);
            p.is_file() && n.starts_with("crash_report_") && n.ends_with(".zip")
        })
        .map(|p| {
            let t = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (t, p)
        })
        .collect();
    zips.sort_by_key(|z| std::cmp::Reverse(z.0));
    zips.first()
        .and_then(|(_, zip)| read_attribution(zip).1)
        .filter(|m| !m.is_empty())
}

/// Reads `_runtime/logs/proxy_boot.txt` and `_runtime/logs/last_boot.json` (`#276`, `#277`).
pub(super) fn check_boot_status(
    mods_dir: &Path,
) -> (
    Option<DoctorCheck>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
) {
    let logs_dir = mods_dir.join("_runtime").join("logs");
    let proxy_path = logs_dir.join("proxy_boot.txt");
    let last_boot_path = logs_dir.join("last_boot.json");

    let proxy_bc = fs::read_to_string(&proxy_path)
        .ok()
        .and_then(|raw| parse_proxy_breadcrumb(&raw));
    let last_boot = fs::read_to_string(&last_boot_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DoctorLastBoot>(&raw).ok());

    let proxy_val = proxy_bc.as_ref().and_then(|p| serde_json::to_value(p).ok());
    let last_val = last_boot
        .as_ref()
        .and_then(|l| serde_json::to_value(l).ok());

    let Some(check) = build_boot_status_check(mods_dir, proxy_bc.as_ref(), last_boot.as_ref())
    else {
        return (None, proxy_val, last_val);
    };
    (Some(check), proxy_val, last_val)
}

/// `fablex_bootstrap`'s answer in a program that is not the game (`ErrNotFound`).
const RC_NOT_THE_GAME: &str = "-2";

pub(super) fn build_boot_status_check(
    mods_dir: &Path,
    proxy_bc: Option<&ParsedProxyBreadcrumb>,
    last_boot: Option<&DoctorLastBoot>,
) -> Option<DoctorCheck> {
    // A crash reporter that FableExt stayed out of says nothing about the game's start.
    let proxy_bc = proxy_bc.filter(|bc| bc.bootstrap_rc != RC_NOT_THE_GAME);
    if proxy_bc.is_none() && last_boot.is_none() {
        return None;
    }

    if let Some(bc) = proxy_bc {
        let rc_failed =
            bc.bootstrap_rc == "running" || (bc.bootstrap_rc != "0" && bc.bootstrap_rc != "none");
        let newer_than_last_boot = match last_boot {
            None => true,
            Some(lb) => bc.ts_unix > lb.ts_unix,
        };
        if bc.load_err != 0 || !bc.bootstrap_found || rc_failed || newer_than_last_boot {
            let mut c = DoctorCheck::new(
                "boot_status",
                Status::Fail,
                "The proxy ran but the core did not start",
            )
            .detail(format!(
                "Proxy tried: {} (path: {}, {}).",
                bc.core_path,
                bc.boot_path,
                age_from_unix_secs(bc.ts_unix)
            ));
            if bc.load_err != 0 {
                c = c.detail(format!(
                    "Windows error {}: {}.",
                    bc.load_err,
                    explain_win32_load_error(bc.load_err)
                ));
                match bc.load_err {
                    126 | 2 | 3 => {
                        c = c
                            .fix("Reinstall the FableExt runtime archive so FableExtMods/_bin/fablex_core.dll is present.")
                            .fix("Check whether antivirus removed fablex_core.dll or a dependency is missing.");
                    }
                    5 | 225 => {
                        c = c.fix("Check your antivirus quarantine (Windows Security > Protection history), restore fablex_core.dll, and add an exclusion for the game folder.");
                    }
                    4551 => {
                        c = c.fix("Windows Smart App Control or a code integrity policy blocked the unsigned DLL; see docs/getting-started/verifying-downloads.");
                    }
                    _ => {
                        c = c.fix("Reinstall FableExt and check Windows Event Viewer or antivirus logs for the blocked DLL.");
                    }
                }
            } else if !bc.bootstrap_found {
                c = c
                    .detail("fablex_core.dll loaded, but the fablex_bootstrap export was not found.")
                    .fix("Reinstall the matching FableExt runtime archive so version.dll and fablex_core.dll come from the same release.");
            } else if bc.bootstrap_rc == "running" {
                c = c
                    .detail("fablex_bootstrap started but never returned (the process exited or crashed during Stage 0).")
                    .fix("Check crash reports below and try Start-FableExt-SafeMode.cmd.");
            } else if rc_failed {
                c = c
                    .detail(format!(
                        "fablex_bootstrap returned error code {}.",
                        bc.bootstrap_rc
                    ))
                    .fix(
                        "Check the log check below for the FX code explaining why Stage 0 stopped.",
                    );
            } else {
                c = c
                    .detail("The proxy ran more recently than last_boot.json, so Stage 1 did not finish.")
                    .fix("Start the game to the title screen, or check crash reports below if the game closed during startup.");
            }
            if let Some(lb) = last_boot {
                c = c.detail(format!(
                    "Previous successful start: {} (FableExt {}, runtime {}).",
                    age_from_unix_secs(lb.ts_unix),
                    lb.fablex_version,
                    lb.runtime
                ));
            }
            return Some(c);
        }
    }

    let lb = last_boot?;
    let when = age_from_unix_secs(lb.ts_unix);
    let commit_suffix = lb
        .fablex_commit
        .as_deref()
        .map(|sha| format!(" ({sha})"))
        .unwrap_or_default();

    if lb.boot_loop_guarded {
        let mut c = DoctorCheck::new(
            "boot_status",
            Status::Warn,
            "FableExt started without native mods because the last starts did not finish",
        )
        .code("FX-W080")
        .detail(format!(
            "Last start: {when} (unix {}), FableExt {}{commit_suffix}, runtime {}.",
            lb.ts_unix, lb.fablex_version, lb.runtime
        ))
        .detail(format!(
            "{} consecutive previous start(s) did not finish before the first frame.",
            lb.boot_loop_unfinished_starts
        ));
        if let Some(blamed) = latest_crash_blamed_mod(mods_dir) {
            c = c
                .detail(format!("Latest crash report blamed mod: {blamed}."))
                .fix(format!(
                    "Disable or update '{blamed}', then start the game once to clear the guard automatically."
                ));
        } else {
            c = c.fix("Disable recently added native (DLL) mods, or run `fablex bisect`, then start the game cleanly to clear the guard.");
        }
        return Some(c);
    }

    if !lb.safe_mode.is_empty() && lb.safe_mode != "off" {
        return Some(
            DoctorCheck::new(
                "boot_status",
                Status::Info,
                format!("Last start ({when}) ran in boot safe mode ({})", lb.safe_mode),
            )
            .code("FX-W081")
            .detail(format!(
                "FableExt {}{commit_suffix}, runtime {}, {} mod(s) loaded.",
                lb.fablex_version,
                lb.runtime,
                lb.loaded_mods.len()
            ))
            .fix("To load mods normally again, remove `safe_mode` under `[boot]` in FableExtMods/_config/fablex.toml (Start-FableExt-SafeMode.cmd clears itself automatically)."),
        );
    }

    let mut c = DoctorCheck::new(
        "boot_status",
        Status::Ok,
        format!(
            "Last successful start: {when} (FableExt {}{commit_suffix}, runtime {}, {} mod(s) loaded)",
            lb.fablex_version,
            lb.runtime,
            lb.loaded_mods.len()
        ),
    )
    .detail(format!(
        "Timestamp: unix {}, exe: {}, trigger: {}.",
        lb.ts_unix, lb.exe, lb.stage1_trigger
    ));
    if !lb.disabled_mods.is_empty() {
        let summary: Vec<String> = lb
            .disabled_mods
            .iter()
            .map(|(m, codes)| format!("{m} ({})", codes.join(", ")))
            .collect();
        c = c.detail(format!(
            "Disabled mods on last start: {}.",
            summary.join("; ")
        ));
    }
    Some(c)
}

pub(super) fn check_logs(mods_dir: &Path, proxy_ok: bool) -> DoctorCheck {
    let logs_dir = mods_dir.join("_runtime").join("logs");
    let current_log = logs_dir.join("fablex.jsonl");
    let prev_log = logs_dir.join("fablex.prev.jsonl");
    let (log, used_prev, text) = match read_tail(&current_log, 512 * 1024)
        .filter(|s| !s.trim().is_empty())
    {
        Some(t) => (current_log, false, t),
        None => match read_tail(&prev_log, 512 * 1024).filter(|s| !s.trim().is_empty()) {
            Some(t) => (prev_log, true, t),
            None => {
                let mut c = DoctorCheck::new(
                    "logs",
                    if proxy_ok { Status::Warn } else { Status::Info },
                    "FableExt has not written a log yet",
                )
                .detail(format!("Expected: {}", rel(mods_dir, &current_log)));
                if proxy_ok {
                    c = c
                        .detail(
                            "If you have started the game since installing FableExt, it did not load.",
                        )
                        .fix("Start the game once (from Steam, or from MO2 / Vortex if you use one), then run the doctor again.")
                        .fix("Steam Deck / Linux: add WINEDLLOVERRIDES=\"version=n,b\" %command% to the game's launch options.")
                        .fix("Check that your antivirus did not block version.dll or fablex_core.dll when the game started.");
                }
                return c;
            }
        },
    };
    let lines: Vec<LogLine> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<LogLine>(l).ok())
        .collect();
    let start = lines.iter().rposition(|l| l.code == "FX-I001").unwrap_or(0);
    let session = &lines[start..];
    let has = |code: &str| session.iter().any(|l| l.code == code);
    let when = age_text(&log).unwrap_or_else(|| "at an unknown time".to_owned());

    let mut problems: BTreeMap<String, (String, Vec<String>, usize)> = BTreeMap::new();
    // Lines without a code cannot be looked up, so they are shown as written.
    let mut uncoded: BTreeMap<&str, usize> = BTreeMap::new();
    let mut uncoded_error = false;
    for l in session {
        let level = l.level.to_ascii_lowercase();
        let is_problem = level == "error" || level.starts_with("warn");
        if !is_problem || l.code == "FX-E310" || l.code == "FX-W503" {
            continue;
        }
        // A copy of an on-screen notice, whose own line has the code.
        if l.code.is_empty() && l.message.contains("(code=FX-") {
            continue;
        }
        if l.code.is_empty() {
            *uncoded.entry(l.message.as_str()).or_default() += 1;
            uncoded_error |= level == "error";
            continue;
        }
        let e = problems
            .entry(l.code.clone())
            .or_insert_with(|| (level.clone(), Vec::new(), 0));
        e.2 += 1;
        for m in &l.mods {
            if !e.1.contains(m) {
                e.1.push(m.clone());
            }
        }
        if e.1.is_empty() && e.2 == 1 && !l.message.is_empty() {
            e.1.push(l.message.chars().take(120).collect());
        }
    }

    let stage = if has("FX-I004") {
        "the game world loaded with mods running"
    } else if has("FX-I003") {
        "mods loaded (stage 1), but the world-ready event has not fired yet"
    } else if has("FX-I001") {
        "stage 0 only: FableExt started but mods never fully loaded"
    } else {
        "no start line found"
    };
    let blocked = ["FX-E501", "FX-E502", "FX-E503", "FX-E504", "FX-W001"]
        .iter()
        .find(|c| problems.contains_key(**c));

    let any_error = uncoded_error || problems.values().any(|(lvl, _, _)| lvl == "error");
    let status = if blocked.is_some() || any_error {
        Status::Fail
    } else if !problems.is_empty() || !uncoded.is_empty() || !has("FX-I003") {
        Status::Warn
    } else {
        Status::Ok
    };
    let title = match (status, blocked) {
        (_, Some(code)) => format!(
            "Last game start ({when}): FableExt stayed off ({})",
            codes::lookup(code).map_or(*code, |h| h.title)
        ),
        (Status::Ok, _) => format!("Last game start ({when}): FableExt ran normally"),
        _ => format!(
            "Last game start ({when}): {} problem(s) in the log",
            problems.len() + uncoded.len()
        ),
    };
    let mut c = DoctorCheck::new("logs", status, title).detail(format!("Got as far as: {stage}."));
    if used_prev {
        c = c.detail(format!(
            "Read from the previous session's rotated log ({}) because fablex.jsonl was missing or empty.",
            rel(mods_dir, &log)
        ));
    }
    for (code, (_, about, count)) in &problems {
        let plain = codes::lookup(code).map_or("unknown code", |h| h.title);
        let times = if *count > 1 {
            format!(" (x{count})")
        } else {
            String::new()
        };
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" [{}]", about.join(", "))
        };
        c = c.detail(format!("{code}{times}{about}: {plain}"));
        if let Some(step) = codes::lookup(code).and_then(|h| h.player_steps.first()) {
            c = c.fix(format!("{code}: {step}"));
        }
        c = c.code(code);
    }
    for (message, count) in uncoded.iter().take(5) {
        let times = if *count > 1 {
            format!(" (x{count})")
        } else {
            String::new()
        };
        let short: String = message.chars().take(200).collect();
        c = c.detail(format!("No code{times}: {short}"));
    }
    if status != Status::Ok && blocked.is_none() && !has("FX-I003") && has("FX-I001") {
        c = c.fix("If the game is still on the title screen this is normal. If it closed or froze, check the crash reports below and try without other overlays.");
    }
    c.detail(format!("Full log: {}", rel(mods_dir, &log)))
}

/// Most of a log that [`check_startup_times`] reads. Start-up lines are at its beginning.
const STARTUP_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// How long the last start took, step by step, from the `fablex-timing` lines in
/// `fablex.jsonl` (`#291`).
pub(super) fn check_startup_times(mods_dir: &Path) -> Option<DoctorCheck> {
    let log = mods_dir.join("_runtime").join("logs").join("fablex.jsonl");
    let mut head = Vec::new();
    fs::File::open(log)
        .ok()?
        .take(STARTUP_LOG_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    let mut total = None;
    let mut steps = Vec::new();
    for line in String::from_utf8_lossy(&head).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["component"] != "fablex-timing" {
            continue;
        }
        let (Some(step), Some(ms)) = (v["step"].as_str(), v["ms"].as_f64()) else {
            continue;
        };
        match v["mod_id"].as_str() {
            Some(mod_id) => steps.push(format!("{step} of '{mod_id}': {ms:.0} ms")),
            None if step == "Total to the first frame" => total = Some(ms),
            None => steps.push(format!("{step}: {ms:.0} ms")),
        }
    }
    if steps.is_empty() {
        return None;
    }
    let title = match total {
        Some(ms) => format!(
            "The last start took {:.1} s to the first frame",
            ms / 1000.0
        ),
        None => "The last start did not reach its first frame".to_owned(),
    };
    let mut check = DoctorCheck::new("startup_times", Status::Info, title);
    check.details = steps;
    Some(check)
}

pub(super) fn check_crash_reports(mods_dir: &Path) -> DoctorCheck {
    let dir = mods_dir.join("_runtime").join("crash_reports");
    let mut zips: Vec<(SystemTime, PathBuf)> = list_dir(&dir)
        .into_iter()
        .filter(|p| {
            let n = file_name_lower(p);
            p.is_file() && n.starts_with("crash_report_") && n.ends_with(".zip")
        })
        .map(|p| {
            let t = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (t, p)
        })
        .collect();
    if zips.is_empty() {
        return DoctorCheck::new("crash_reports", Status::Ok, "No crash reports");
    }
    zips.sort_by_key(|z| std::cmp::Reverse(z.0));
    let recent = zips
        .iter()
        .filter(|(t, _)| {
            SystemTime::now()
                .duration_since(*t)
                .map_or(true, |d| d.as_secs() < 7 * 86_400)
        })
        .count();
    let mut c = DoctorCheck::new(
        "crash_reports",
        if recent > 0 {
            Status::Warn
        } else {
            Status::Info
        },
        format!(
            "{} crash report(s), {recent} from the last 7 days",
            zips.len()
        ),
    );
    let mut blamed = BTreeSet::new();
    for (_, zip) in zips.iter().take(3) {
        let (code, mod_id) = read_attribution(zip);
        let who = mod_id.clone().unwrap_or_else(|| "no mod named".to_owned());
        c = c.detail(format!(
            "{} ({}): {} [{}]",
            exe_label(Some(zip)),
            age_text(zip).unwrap_or_default(),
            code.clone().unwrap_or_else(|| "crash".to_owned()),
            who
        ));
        if let Some(m) = mod_id.filter(|m| !m.is_empty()) {
            blamed.insert(m);
        }
        if let Some(code) = code {
            c = c.code(&code);
        }
    }
    if !blamed.is_empty() {
        c = c.fix(format!(
            "Disable the mod(s) named: {}, and send the newest crash_report zip to their author (delete crash.dmp first before posting publicly, or run `fablex doctor --bundle`).",
            blamed.into_iter().collect::<Vec<_>>().join(", ")
        ));
    } else {
        c = c.fix(
            "Run `fablex doctor --bundle` for a privacy-safe zip, or delete crash.dmp from the newest crash_report zip before posting publicly.",
        );
    }
    c.fix(format!(
        "Once dealt with, move old reports into {}/acknowledged/ so they stop showing here.",
        rel(mods_dir, &dir)
    ))
}

pub(super) fn read_attribution(zip_path: &Path) -> (Option<String>, Option<String>) {
    let Ok(file) = fs::File::open(zip_path) else {
        return (None, None);
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return (None, None);
    };
    let Ok(entry) = archive.by_name("attribution.json") else {
        return (None, None);
    };
    let mut raw = String::new();
    if entry.take(1 << 20).read_to_string(&mut raw).is_err() {
        return (None, None);
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (None, None);
    };
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(str::to_owned)
            .filter(|x| !x.is_empty())
    };
    // FableExt's own reports name the mod in `mod_id`; Sledgehammer's (on
    // `[core] runtime = "sledgehammer"`) in `owner`.
    let owner = s("mod_id")
        .or_else(|| s("owner"))
        .filter(|m| m != "unknown");
    (s("error_code").or_else(|| s("code")), owner)
}

#[derive(Debug, Deserialize)]
pub(super) struct DoctorAssetStrikesFile {
    schema: String,
    #[serde(default)]
    files: BTreeMap<String, DoctorAssetStrikeEntry>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DoctorAssetStrikeEntry {
    mod_id: String,
    vpath: String,
    consecutive_crashes: u32,
    disabled: bool,
}

pub(super) fn check_asset_strikes(mods_dir: &Path, reset: bool) -> Option<DoctorCheck> {
    let path = mods_dir.join("_runtime").join("asset_strikes.json");
    if reset {
        if path.is_file() {
            return match fs::remove_file(&path) {
                Ok(()) => Some(
                    DoctorCheck::new(
                        "asset_strikes",
                        Status::Ok,
                        "Cleared asset crash strikes; previously disabled files will load again on the next launch",
                    )
                    .detail(format!("Removed {}", rel(mods_dir, &path))),
                ),
                Err(e) => Some(
                    DoctorCheck::new(
                        "asset_strikes",
                        Status::Fail,
                        format!("Could not reset asset strikes: {e}"),
                    )
                    .detail(format!("File: {}", path.display())),
                ),
            };
        }
        return Some(DoctorCheck::new(
            "asset_strikes",
            Status::Ok,
            "No asset strikes were recorded",
        ));
    }

    let raw = fs::read_to_string(&path).ok()?;
    let parsed: DoctorAssetStrikesFile = serde_json::from_str(&raw).ok()?;
    if parsed.schema != "fablex.asset-strikes/1" {
        return None;
    }
    let disabled: Vec<&DoctorAssetStrikeEntry> =
        parsed.files.values().filter(|e| e.disabled).collect();
    if disabled.is_empty() {
        return None;
    }
    let mut c = DoctorCheck::new(
        "asset_strikes",
        Status::Warn,
        format!(
            "{} suspected asset file(s) disabled after repeated crashes",
            disabled.len()
        ),
    )
    .code("FX-W431");
    for entry in disabled {
        c = c.detail(format!(
            "{} (mod '{}'): suspected after {} consecutive crashes",
            entry.vpath, entry.mod_id, entry.consecutive_crashes
        ));
    }
    Some(
        c.fix("Update or remove the mod whose asset is listed above (a changed file clears its strikes automatically).")
            .fix("Or re-enable every disabled file with: fablex doctor --reset-asset-strikes"),
    )
}

/// Mods that stay off because their plugin crashed the game (`FX-W432`).
pub(super) fn check_plugin_crashes(mods_dir: &Path) -> Option<DoctorCheck> {
    use fablex_scene::plugin_crashes::{PluginCrashes, PLUGIN_CRASHES_CODE};
    let off = PluginCrashes::load(mods_dir).set_aside;
    let first = off.keys().next()?.clone();
    let mut c = DoctorCheck::new(
        "plugin_crashes",
        Status::Warn,
        format!(
            "{} mod(s) are off because their plugin crashed the game",
            off.len()
        ),
    )
    .code(PLUGIN_CRASHES_CODE);
    for (mod_id, crash) in &off {
        c = c.detail(format!(
            "{mod_id}: crashed in {}, see _runtime/crash_reports/{}",
            crash.site, crash.report
        ));
    }
    Some(
        c.fix("Update the mod and send its author the crash report. It loads again when its files change.")
            .fix(format!("Or try it as it is: fablex mods enable {first}")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256sums() {
        let h = "a".repeat(64);
        let text = format!("{h}  version.dll\n{h} *FableExtMods/_bin/fablex_core.dll\nbad line\n");
        let sums = parse_sums(&text);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[1].1, "FableExtMods/_bin/fablex_core.dll");
    }

    #[test]
    fn reserved_entries_are_not_mods() {
        assert!(is_reserved_mods_entry("_bin"));
        assert!(is_reserved_mods_entry("_selftest"));
        assert!(is_reserved_mods_entry("licenses"));
        assert!(!is_reserved_mods_entry("my_mod"));
    }

    #[test]
    fn status_ordering_puts_fail_last() {
        assert!(
            Status::Fail > Status::Warn && Status::Warn > Status::Info && Status::Info > Status::Ok
        );
    }
}
