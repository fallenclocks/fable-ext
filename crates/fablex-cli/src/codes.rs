//! Plain-language help for every `FX-*` code, for players first and mod authors second.
//!
//! This is the one place that says, in everyday words, what a code means for someone's game
//! and what to do about it. `fablex explain`, `fablex doctor`, the MO2 plugin and the Vortex
//! extension (through `fablex doctor --json`) all show this text. The technical catalog for
//! mod authors stays in `docs/src/content/docs/reference/error-codes.md`; a test keeps the two
//! lists of codes in step, and another keeps the generated docs section in step with this file.

use serde::Serialize;

/// Who usually has to act on a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    /// The player can fix it (install, config, load order).
    Player,
    /// Only the mod's author can fix it; the player can disable or report the mod.
    Author,
    /// A normal status line; nobody needs to act.
    Status,
}

/// Help text for one code.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CodeHelp {
    /// The code, such as `FX-E304`.
    pub code: &'static str,
    /// One-line plain summary.
    pub title: &'static str,
    /// What it means for the player's game.
    pub meaning: &'static str,
    /// Steps a player can take, in order. Empty for status codes.
    pub player_steps: &'static [&'static str],
    /// What a mod author should do. Empty when it is not an author problem.
    pub author_fix: &'static str,
    /// Who usually has to act.
    pub audience: Audience,
}

const REPORT: &str = "If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.";

/// Closing step for problems in FableExt itself rather than in one mod.
const REPORT_FABLEXT: &str = "If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/";

macro_rules! help {
    ($code:literal, $aud:ident, $title:literal, $meaning:literal, [$($step:expr),* $(,)?], $author:literal) => {
        CodeHelp {
            code: $code,
            title: $title,
            meaning: $meaning,
            player_steps: &[$($step),*],
            author_fix: $author,
            audience: Audience::$aud,
        }
    };
}

/// Every code FableExt emits, in catalog order.
pub const CATALOG: &[CodeHelp] = &[
    // FX-E1xx: manifests, dependencies, load order.
    help!("FX-E101", Author, "A mod is not installed correctly, or its manifest.json is broken",
        "FableExt could not read one mod's manifest.json, the folder name does not match the mod's id, or the mod is installed more than once. A mod with a broken manifest is not loaded. Of several copies, the newest is loaded.",
        ["Make sure the mod is installed as FableExtMods/<mod_id>/manifest.json, not one folder deeper (a common unzip mistake), and that there is only one folder for it. If the message says the mod is installed more than once, delete the folder it says is ignored.",
         "Reinstall the mod with your mod manager instead of copying files by hand.",
         REPORT],
        "Validate with `fablex check`; keep `mod_id` equal to the folder name and `schema_version` at 1."),
    help!("FX-E102", Player, "A mod needs another mod that is missing or the wrong version",
        "A mod lists a requirement that is not installed, is turned off, or is too old or too new. That mod (and anything that needs it) is turned off.",
        ["Open the mod's Nexus page, check its Requirements tab, and install or update what it lists.",
         "Make sure the required mod is enabled in your mod manager.",
         REPORT],
        "Loosen or fix the SemVer range in `dependencies` if your mod really works with the installed version."),
    help!("FX-E103", Player, "A mod was made for a different game version",
        "The mod says which Fable versions it supports, and yours is not one of them. It is turned off so it cannot break your game.",
        ["Check the mod's Nexus page for an update for your game version.",
         "If you just updated the game, wait for the mod author to update it.",
         REPORT],
        "Test on the new build and widen `game_build_range`, or publish an update."),
    help!("FX-E104", Player, "Two or more mods each say they must load after the other",
        "The listed mods have a circular \"load after\" or dependency rule, so FableExt cannot order them. They are turned off.",
        ["Disable one of the mods named in the message.",
         "Check those mods' Nexus pages for compatibility notes or patches.",
         REPORT],
        "Remove the circular `dependencies` / `load_after` edge between the listed mods."),
    help!("FX-E108", Player, "A native plugin mod was built for a different FableExt ABI",
        "The native plugin's C ABI version falls outside the range this FableExt build supports. Lua and data mods are unaffected. The mod is turned off.",
        ["If the message says to update FableExt, install the latest FableExt release.",
         "If the message says to update the mod, check the mod's Nexus page for a rebuild.",
         REPORT],
        "Only native plugin mods need `abi_version`; rebuild against a supported SDK ABI within the host's supported range."),
    help!("FX-E109", Player, "A mod needs a part of the game FableExt cannot reach on this game version",
        "The mod needs game features (such as characters or the UI) that FableExt has not been able to find on this game version yet. Usually this happens right after a game update.",
        ["Install the newest ID table for your game version (a separate download on FableExt's Nexus page), or update FableExt.",
         "Until then, disable the mod named in the message.",
         REPORT],
        "Mark domains you can live without as optional and check them at runtime with `query_domain`."),
    help!("FX-E110", Player, "A mod needs another mod's API, and it is missing or too old",
        "The mod uses an API published by another mod (a framework), and no enabled mod provides that API at a version it can use. The mod is not loaded.",
        ["Install or enable the framework mod named in the message.",
         "If it is installed, update it from its Nexus page; the message says which version is needed.",
         REPORT],
        "List the interface in `requires_interfaces` only when the mod cannot work without it; otherwise check `fablex.interop.version` at runtime."),
    help!("FX-E111", Player, "A mod needs a game feature FableExt does not offer yet",
        "The mod needs a FableExt feature (a capability) that is not available on this game version or this FableExt release. The mod is not loaded.",
        ["Update FableExt; new features arrive through updates.",
         "Until then, disable the mod named in the message.",
         REPORT],
        "Move optional capabilities out of `required_capabilities` and test them with `fablex.has` at runtime."),
    help!("FX-E112", Player, "The load order file is damaged, or lists a mod that is not installed",
        "FableExtMods/fablex_load_order.json does not fit the installed mods. If it lists a mod that is gone, only that entry is skipped. If the file cannot be read, no mod loads.",
        ["Let your mod manager write it again: in MO2, change any mod's priority and back; in Vortex, deploy again.",
         "Or delete fablex_load_order.json; FableExt will order mods by their own rules.",
         REPORT],
        ""),
    help!("FX-E113", Author, "A mod's settings menu description is broken",
        "The mod's config.ui.toml has a mistake, so its settings do not show in the settings menu. The mod itself may still run.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Fix `config.ui.toml` to match the settings schema; `fablex check` points at the line."),
    help!("FX-E114", Author, "A mod's settings do not match its defaults",
        "A setting in the mod's settings menu does not match its default values, so that setting is skipped.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Align each setting's key, type, bounds or options with `config.defaults.toml`."),
    // FX-E2xx: data patches and file overrides.
    help!("FX-E115", Player, "Two mods use the same key",
        "Two mods (or a mod and FableExt itself) start with the same key binding, so one key press triggers both.",
        ["Open the mod settings menu (F10) and give one of the two actions a different key.",
         "If a mod has no setting for its key, ask its author to add one."],
        "Pick a less common default key, or add a `keybind` setting in config.ui.toml so players can change it."),
    help!("FX-E116", Player, "A mod needs a newer version of FableExt",
        "The mod's manifest declares `requires_fablex` for a newer FableExt release than the one installed. The mod is skipped for this session and is not broken.",
        ["Update FableExt to the latest release.",
         "Until you update, keep the mod disabled if other mods depend on it."],
        "Set `requires_fablex` to the oldest FableExt release that provides the features your mod calls."),
    help!("FX-E117", Player, "A mod manifest uses a field this FableExt version does not know yet",
        "The mod's manifest.json contains a field added in a newer FableExt release. The mod stays disabled for this session because the runtime does not know what that field requires.",
        ["Update FableExt to the latest release.",
         "If FableExt is already up to date, report the unknown field name to the mod author."],
        "Run `fablex check` before publishing to catch typos in manifest.json and declare `requires_fablex` when adopting new manifest fields."),
    help!("FX-E201", Author, "A mod's data patch file is broken",
        "One of the mod's .patch.json files is invalid, so FableExt skipped the mod's patches.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Validate against `patch.schema.json`; use keyed selectors such as `[@id='...']`, never positions like `[3]`."),
    help!("FX-E202", Author, "A mod tried to write the wrong kind of value into game data",
        "A mod's patch put, for example, text where the game expects a number. That change was skipped.",
        ["Check the mod's Nexus page for an update; this often happens after a game update.", REPORT],
        "Match `value_type` and `value` to the attribute's real type; `fablex inspect --trace` shows it."),
    help!("FX-E203", Author, "A mod ships a damaged game file",
        "A file in the mod's assets folder is damaged or not a real game file. It is not used.",
        ["Download and reinstall the mod; the download may have been cut short.", REPORT],
        "Re-export the asset and verify it with `fablex inspect`."),
    help!("FX-E205", Status, "Two mods change the same value; the later one wins",
        "Both mods set the same value. The one lower in your load order (loaded later) wins. This is normal.",
        ["Nothing to do. To let the other mod win, move it lower in your mod manager's load order."],
        "Prefer `add` / `multiply` operations when you want changes to stack with other mods."),
    help!("FX-E209", Player, "Two mods cannot be used together",
        "One of the two mods says it does not work with the other, or both must be the only one changing the same file or value. The one that loads first stays on, and the later one is turned off.",
        ["Choose one of the two mods and switch the other off, with your mod manager or in game under F10 > Mod Status. If you keep the later one, switch off the earlier one.",
         "Look on both mods' Nexus pages for a compatibility patch.",
         REPORT],
        "Only list a mod under `conflicts`, or mark a path `exclusive`, when the two truly cannot work together."),
    help!("FX-E210", Player, "A mod replaces a whole file and wipes out another mod's changes",
        "A mod later in your load order replaces a whole game file, so an earlier mod's smaller changes to that file are lost.",
        ["Move the mod that replaces the whole file above (earlier than) the other mod in your load order.",
         "Or keep only one of them.",
         REPORT],
        "Ship a `.patch.json` instead of a whole-file override when you only change part of a file."),
    help!("FX-E214", Author, "A mod's patch did not find what it wanted to change",
        "A mod tried to change something that is not there, often because the game was updated or another mod removed it. That change was skipped.",
        ["Check the mod's Nexus page for an update.", "Try moving the mod in your load order.", REPORT],
        "Fix the selector, or set `\"on_missing\": \"skip\"` for optional compatibility patches."),
    help!("FX-E215", Author, "A mod's patch matched more than it meant to",
        "A mod's change would have hit several entries instead of one, so FableExt skipped it to be safe.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Narrow the selector or set `\"allow_multi_match\": true` if that is intended."),
    help!("FX-E216", Player, "A mod's change was skipped because another mod removed that part",
        "An earlier mod removed something this mod wanted to change. Nothing broke; the change was skipped.",
        ["If you want both mods' changes, move this mod above the one that removes things.",
         "Check both mods' pages for compatibility notes."],
        "Add a `when.mod_not_loaded` guard or document the load order your mod needs."),
    help!("FX-W217", Author, "A mod's patch has nothing to change",
        "A mod wants to change a game file that FableExt cannot find or read, so that change does nothing. The rest of the mod still works.",
        ["Check the mod's Nexus page for an update, above all after a game update.",
         "If the page says the mod needs another mod, install that one too.",
         REPORT],
        "The log line names the file and the reason. Check the target path against the game's files. FableExt can change `.bxml`, binary `.xml` and `.str` files that are loose or in a plain `.zip`; it cannot read encrypted files. For `.slt` databases, see `[database] live_patches`."),
    help!("FX-W218", Author, "A mod's patch no longer fits the game's file",
        "The game's file does not look the way this patch expects, often because the game was updated. FableExt skipped that patch. The rest of the mod still works.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "The log line names the first operation that failed. Compare the selector and value with the game's current file, or set `\"on_missing\": \"skip\"` for optional operations."),
    help!("FX-W219", Author, "A mod's file replaces nothing in the game",
        "The mod ships a file for a path that the game does not have, so the game never uses it. The rest of the mod still works.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Compare the path after `assets/` with the game's files. The path must match to the end, but letter case does not matter. A file that is new on purpose belongs in `new_assets/`."),
    // FX-E22x-E23x: mesh lint (fablex check / fablex mesh check).
    help!("FX-E220", Author, "A mod's mesh is rigged to bones the character does not have",
        "Parts of that mesh would follow the wrong bone or none, so it can stretch or stay behind when the character moves.",
        ["Check the mod's Nexus page for an update, or disable the mod if the mesh looks wrong.", REPORT],
        "Rig to the target skeleton and remove extra vertex groups before export."),
    help!("FX-E221", Author, "A mod's mesh has parts that follow no bone",
        "Some vertices of a rigged mesh have no bone weight, so they stay in place or stretch when the character moves.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Weight every vertex to at least one bone."),
    help!("FX-E222", Author, "A mod's mesh uses too many bones per vertex",
        "The game drops the extra bone influences, which bends parts of the mesh the wrong way.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Limit influences per vertex and normalize the weights before export."),
    help!("FX-E223", Author, "A mod's mesh has bone weights that do not add up",
        "Parts of the mesh may shrink or swell slightly when the character moves.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Normalize all weights before export."),
    help!("FX-E224", Author, "A mod's model is missing a detail level",
        "The model has no full-detail version, or skips a detail level, so it may vanish at some distances.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Provide LOD 0 and every LOD in between."),
    help!("FX-E225", Author, "A mod's model looks different at different distances",
        "Its detail levels use different materials or bones, so it can pop or change look as you move away.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Use the same materials and bones on every LOD."),
    help!("FX-E226", Author, "A mod's mesh does not fit its material",
        "The material's shader cannot read the mesh's vertex data, which shows as black or exploded geometry.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Export with the layout the material expects, or bind a matching material."),
    help!("FX-E227", Author, "A mod's mesh has no texture coordinates",
        "Textures on that mesh will look like one flat color.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Unwrap the mesh or transfer UVs from the original before export."),
    help!("FX-E228", Author, "A mod's mesh has no tangents",
        "Surface detail (normal maps) on that mesh will be lit wrongly.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Export tangents."),
    help!("FX-E229", Author, "A body mod does not match the body type it says it is for",
        "Outfits or parts made for that body type may show gaps or not follow the body.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Start from the family's reference body and keep its bones and seam vertices."),
    help!("FX-E230", Author, "A mod's mesh has broken triangles",
        "Some triangles have no area. Usually harmless, but they can cause lighting glitches.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Merge by distance and delete degenerate geometry."),
    help!("FX-E231", Author, "A mod's mesh has invalid data",
        "The mesh contains invalid numbers or indices; the game can crash or draw spikes across the screen.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Re-export the mesh; apply transforms and clean it up."),
    help!("FX-E232", Author, "A mod's mesh has a wrong bounding box",
        "The game may hide the mesh when it is still on screen.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Recompute bounds on export."),
    help!("FX-E233", Player, "Two mods spell the same file differently",
        "Two file paths differ only in capital letters. Windows treats them as one file, so which one wins is unpredictable.",
        ["If something looks wrong, disable one of the two mods named in the message.", REPORT],
        "Spell the path exactly like the game's own file."),
    help!("FX-E234", Author, "A mod's mesh uses a bone nobody adds to the character",
        "The mesh is rigged to an extra bone that cannot be added to the skeleton, so parts of it would not move.",
        ["If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.", REPORT],
        "Parent every extra bone to a bone of the target skeleton and use plain names; fablex declares it on build."),
    help!("FX-E235", Author, "A mesh file does not follow the export conventions",
        "The glTF file has something the mesh compiler cannot turn into a game mesh as it is.",
        ["This only appears while building a mod. Ask the mod's author if you see it.", REPORT],
        "Follow the glTF conventions page (triangles, _LOD names, applied transforms, materials, shape keys named after morph channels)."),
    help!("FX-E236", Author, "A mod ships a test mesh the game cannot load",
        "The mesh was built in FableExt's synthetic test layout, which exists only for testing the tools.",
        ["Disable the mod and check its Nexus page for a fixed version.", REPORT],
        "Rebuild the mesh with a game layout (fablex mesh build without --layout synthetic-v1)."),
    // FX-?24x: new items and new files (content/*.json, new_assets/).
    help!("FX-E240", Author, "A mod's new-item file cannot be read",
        "One of the mod's content/*.json files is broken or does not match the format. The items in it are skipped; the rest of the mod still loads.",
        ["Check the mod's Nexus page for a fixed version.", REPORT],
        "Fix the file so it matches schemas/content.schema.json; `fablex check` shows the file and the problem."),
    help!("FX-E241", Author, "A mod declares an item or file under another mod's name",
        "New items must be named `<mod_id>:<name>` with the mod's own ID, and new files can only go in its own new_assets/ folder. The item or file at fault is skipped.",
        ["Check the mod's Nexus page for a fixed version.", REPORT],
        "Write just the item name (core adds your mod_id), keep each name unique, and put new files in your own new_assets/. Use `extend` to add data to another mod's item."),
    help!("FX-E242", Player, "A new item needs something that is missing",
        "A new item copies another item, uses a file, or extends an item that is not there: usually a mod it builds on is missing or disabled. That item is skipped.",
        ["Install and enable the mods listed on the item mod's Nexus page as requirements.",
         "Run `fablex check` to see which item and which reference.", REPORT],
        "List every mod whose items or files you use under dependencies, and check template IDs and asset paths."),
    help!("FX-W243", Player, "Two mods change the same detail of an item",
        "Both mods set the same value on one new item. The mod later in the load order wins; the item still works.",
        ["Nothing to do if the result is what you want.",
         "Otherwise move the mod whose value you want lower (later) in your mod manager's load order."],
        "If your mod should not override the other, use a different ext key or ask the other author which one owns it."),
    help!("FX-W244", Player, "A mod replaces another mod's new file",
        "A mod ships its own copy of a file another mod added, such as a retexture of a new sword. The copy from the mod later in the load order is used.",
        ["Nothing to do if this is a retexture or patch you installed on purpose.",
         "If the replacement is not used, place the replacing mod after the original in your load order."],
        "Add the original mod to your dependencies so your replacement always loads after it."),
    help!("FX-W245", Player, "A save knows a new item by a different number",
        "This save was made on another PC, or before FableExt's list of new items was reset, and one item number does not match. That item may be missing or show as something else in this save.",
        ["Do not delete FableExtMods/_runtime/content_ids.json; it keeps new items stable between saves.",
         "If you moved saves from another PC, copy that PC's content_ids.json too.", REPORT_FABLEXT],
        ""),
    help!("FX-E246", Author, "A new item could not be created in the game",
        "The game refused a new item, or the item it copies does not exist in this game version. That item (and items that copy it) are missing; the rest of the mod works.",
        ["Update the mod and FableExt; the game may have changed.", REPORT],
        "Check that the template is a base item `fablex.inventory.known_items()` lists, and read the reason in the log line."),
    help!("FX-I247", Status, "New items will appear once this game version is supported",
        "Mods declare new items, but FableExt cannot create items on this game version yet. Mods can still read them with fablex.content.",
        [],
        ""),
    help!("FX-W248", Status, "Mod content IDs were reallocated for a new engine ID range",
        "The engine bridge's content ID range or scheme changed since the last run, so FableExt assigned fresh engine numbers in _runtime/content_ids.json. Co-saves store full namespaced IDs and remain valid.",
        [],
        ""),
    // FX-?25x: value pipelines.
    help!("FX-W250", Player, "Two mods both override the same game formula",
        "More than one active mod replaces the base value on the same pipeline seam (for example shop prices). By default the mod later in load order wins.",
        ["Nothing to do if the later mod's formula is the one you want.",
         "Otherwise pin the winner under `[pipelines.winners]` in FableExtMods/_config/fablex.toml, or disable one of the mods."],
        "Prefer `add` and `multiply` over `override` so mods compose without conflicting."),
    help!("FX-I251", Status, "One mod's pipeline override takes precedence over another",
        "More than one mod declares an override on the same pipeline seam, and either priority or `[pipelines.winners]` picks the winner.",
        [],
        ""),
    help!("FX-E252", Author, "A mod tried to override a pipeline seam it did not declare",
        "A mod attempted to register a strong override on a value pipeline without listing that seam in manifest.json `pipeline_overrides`. That registration was refused.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Add the seam name to `pipeline_overrides` in manifest.json, or switch to `add`, `multiply`, or a weak override."),
    // FX-E3xx: game hooks and overlay.
    help!("FX-E302", Player, "FableExt could not find part of the game on this version",
        "The game was probably updated and some game code moved. Mods that use that code are switched off; the rest keep working.",
        ["Install the newest ID table for your game version (a separate download on FableExt's Nexus page), or update FableExt.",
         "If you just updated the game, a new ID table may not be out yet. See https://fablex.dev/getting-started/game-updates/",
         REPORT_FABLEXT],
        "Nothing to do in your mod; the address library is updated centrally."),
    help!("FX-E303", Player, "FableExt found more than one possible match for a piece of game code",
        "FableExt refuses to guess, so it did not use that piece of game code. Mods that need it may be switched off.",
        ["Update FableExt to the latest release.", REPORT_FABLEXT],
        ""),
    help!("FX-E304", Player, "A mod was switched off because your game version is not supported yet",
        "The mod needs a piece of game code that FableExt has not found on your game version yet. Only that mod is off; the others keep loading.",
        ["Install the newest ID table for your game version (a separate download on FableExt's Nexus page).",
         "Check the mod's Nexus page for an update.",
         "`fablex doctor` tells you whether your game version is in FableExt's table."],
        "List only the IDs you really need in `requires_ids`."),
    help!("FX-E305", Author, "A native plugin probably reads game data at fixed offsets",
        "The plugin uses address IDs in an area where FableExt has field IDs, but declares none. Fixed offsets break when a game patch moves a field, even though the plugin still loads.",
        ["Read fields with resolve_field (Rust: HostApi::resolve_field) and list the field IDs in requires_ids.",
         "See the address library reference: field offsets."],
        ""),
    help!("FX-E310", Status, "The in-game overlay is off on purpose",
        "The overlay (settings menu, console and warnings) is off because of safe mode or `ui.overlay_enabled = false`, or because the last three starts of the game did not finish. Mods still work. A warning about mod save data that the game could not show appears in a Windows message at the next start.",
        ["To turn the overlay on again, remove the line `overlay_enabled = false` under `[ui]` in FableExtMods/_config/fablex.toml."],
        ""),
    help!("FX-E312", Player, "The graphics driver reset while the game was running",
        "Windows reported that the GPU was removed or reset. This is usually a driver, overclock or overlay problem rather than a mod.",
        ["Update your graphics driver and undo any GPU overclock.",
         "Turn off other overlays (ReShade, RivaTuner, Discord, frame generation tools) and try again.",
         "Turn off the FableExt overlay: `overlay_enabled = false` under `[ui]` in FableExtMods/_config/fablex.toml.",
         REPORT_FABLEXT],
        ""),
    // FX-E4xx: scripts, native plugins, saves.
    help!("FX-E401", Author, "A Lua mod hit an error",
        "A script mod hit an error, so FableExt skipped that one call. The game and other mods keep running. If the errors keep coming, FableExt pauses the mod for a while, and then turns it off until the game restarts.",
        ["Check the mod's Nexus page for an update.", "Disable the mod if it keeps happening.", REPORT],
        "Fix the error at the file and line in the traceback; `local variables` shows the values there. Three errors within 600 frames suspend the mod (FX-W430); repeated suspensions quarantine it. Hot reload starts it again with a clean record."),
    help!("FX-E402", Author, "A Lua mod used too much memory or time and was turned off",
        "A script mod was using too much memory or slowing your game down too much, so FableExt turned it off until the game restarts to protect your game.",
        ["Check the mod's Nexus page for an update.", "Disable the mod if it keeps happening.", REPORT],
        "Spread work across frames with `fablex.task`, or raise `lua_limits` if the cost is justified."),
    help!("FX-E403", Player, "FableExt could not save or load its extra save data",
        "Mods keep their own data in one `.fablex` file for each game save, in the folder FableExtMods/_saves. A failed read can start mods with empty data. A failed backup or write can leave the previous co-save in place.",
        ["Check that your disk has free space and that the FableExtMods folder is not read-only or blocked by antivirus or cloud sync.",
         "Damaged files are kept next to the co-save as `.fablex.corrupt` or `.fablex.unread`, with a number when there are several. You can move or delete them. If FableExt cannot make such a copy, it does not write to that slot.",
         REPORT_FABLEXT],
        ""),
    help!("FX-E404", Author, "A Lua mod uses an old FableExt function",
        "The mod calls a function that has a newer replacement. It still works; this is a note for the mod's author.",
        ["Nothing to do. The mod keeps working.", "If you want the note gone, check the mod's Nexus page for an update."],
        "Switch to the replacement named in the message. Deprecated functions keep working for at least six months; see the stability policy."),
    help!("FX-E405", Author, "A mod's DLL crashed the game",
        "A native (DLL) mod crashed. FableExt wrote a crash report that names the mod.",
        ["Disable the mod named in the crash report.",
         "Send the crash_report_*.zip from FableExtMods/_runtime/crash_reports/ to that mod's author.",
         "Check the mod's Nexus page for an update."],
        "Read `SUMMARY.txt` and `attribution.json` in the crash report: they name the callback that faulted. With the optional crash watcher installed, the report also has a `crash.dmp` to open in a debugger."),
    help!("FX-E406", Author, "A mod's DLL reported an error, or a DLL it needs is missing",
        "A native (DLL) mod reported that something went wrong, and the game keeps running. `fablex check` and `fablex doctor` use the same code when a mod's DLL needs another DLL that is not installed: that mod's DLL then fails to load.",
        ["Check the mod's Nexus page for an update, or for another file it says to install.", REPORT],
        "Look up the `FablexStatus` code in the log next to your `mod_id`. For a missing DLL, ship it in `plugins/` beside your plugin, or link it statically."),
    help!("FX-E407", Player, "A mod was switched off while the game started",
        "FableExt turned off one mod (and mods that need it) because of another problem. The message lists the reason code; the other mods loaded normally.",
        ["Look up each code listed in the message on https://fablex.dev/getting-started/troubleshooting/ and follow its steps.", REPORT],
        "Fix the cause code listed with the disabled mod."),
    help!("FX-E408", Player, "FableExt stopped after an internal error",
        "Something inside FableExt itself failed while the game started or ran, so FableExt switched off for this session. No mods run until you restart the game.",
        ["Restart the game.",
         "If it keeps happening, set `runtime = \"fablex\"` under `[core]` in FableExtMods/_config/fablex.toml to use FableExt's own runtime instead.",
         REPORT_FABLEXT],
        ""),
    help!("FX-E409", Player, "A save holds newer mod data than the installed version of that mod",
        "This save was written by a newer version of the named mod (`cosave.schema` is higher than the version currently installed). FableExt disabled that mod for this save and kept its saved data parked and untouched.",
        ["Update the named mod to the version that wrote this save.",
         "Or load an older save made before you upgraded that mod."],
        "Increment `cosave.schema` in `manifest.json` whenever your co-save layout changes in a way older versions of your mod cannot read."),
    // FX-E5xx: safety gate.
    help!("FX-E501", Player, "FableExt is switched off by its kill switch",
        "Someone (maybe you, maybe a troubleshooting guide) turned FableExt off. No mods load.",
        ["Delete FableExtMods/_config/DISABLE_FABLEX if it exists.",
         "Set `kill_switch = false` under `[safety]` in FableExtMods/_config/fablex.toml.",
         "Remove the FABLEX_DISABLE environment variable if you set one."],
        ""),
    help!("FX-E502", Player, "This is the Microsoft Store / Game Pass version of the game",
        "FableExt only supports the Steam version of Fable. Store and Game Pass installs are protected and FableExt stays off there.",
        ["Use the Steam version of the game."],
        ""),
    help!("FX-E503", Player, "Anti-cheat is running, so FableExt switched itself off",
        "FableExt is single-player only and never runs next to anti-cheat.",
        ["Start the game in offline / single-player mode without anti-cheat.", REPORT_FABLEXT],
        ""),
    help!("FX-W503", Status, "Anti-cheat files are installed but not running",
        "The game ships anti-cheat files, but they were not loaded this session, so FableExt runs normally and keeps checking.",
        [],
        ""),
    help!("FX-E504", Player, "The game is online, so FableExt switched itself off",
        "FableExt is single-player only. It switches itself off when the game was started with an online option (such as `-online`). It cannot detect an online session started from inside the game yet, so do not use FableExt online.",
        ["Restart the game and play offline."],
        ""),
    // Runtime status lines.
    // FX-?6xx: character registries (tags, rules, body packages, exclusion list).
    help!("FX-E601", Author, "A mod's character data file is broken",
        "One of the mod's character files (character/tags.json, character/bodies.json or character/morphs.json), or your character exclusion list, has a mistake. That whole file is ignored, so the bodies or tags it adds do not appear.",
        ["Check the mod's Nexus page for an update.",
         "If the message names FableExtMods/_user/character_exclusions.json, fix or delete that file; nothing is excluded until it reads cleanly.",
         REPORT],
        "Validate the file against `schemas/character_tags.schema.json`, `schemas/character_bodies.schema.json` or `schemas/character_morphs.schema.json`; IDs you declare must be `<your mod_id>:<name>`."),
    help!("FX-E602", Player, "A mod refers to a body, family, tag, morph channel or file that is not there",
        "A mod's character data names something no installed mod provides, or a file it does not ship. The part that refers to it is left out; the rest of the mod works.",
        ["If the message names another mod's family or package, install that mod (it is usually listed as a requirement on the Nexus page).",
         "Otherwise reinstall the mod; a file may be missing from the download.",
         REPORT],
        "Ship every file a package lists, spell IDs exactly, and list the framework that declares your family in `dependencies`."),
    help!("FX-E603", Author, "A body mesh uses bones its body family does not have",
        "A body package is skinned to bones its family does not declare, so outfits made for that family would not follow it. The package is left out.",
        ["Check the mod's Nexus page for an update.", REPORT],
        "Skin the mesh only to the family's bones, or ask the family's author to add the bone; `fablex mesh check --family` shows which bones."),
    help!("FX-W604", Player, "An outfit does not fit the body a mod picked",
        "An actor wears an outfit made for a different body family than the body a mod chose, so FableExt keeps the game's own body for that actor instead of showing a broken outfit.",
        ["Nothing breaks. To get the modded body on that actor, use an outfit made for its body family, or a conversion from the outfit's Nexus page.",
         REPORT],
        "Declare the families your outfit really fits in `fits`, or pick packages of a family the outfit fits."),
    help!("FX-W610", Status, "Two mods want to choose the body of the same characters; one wins",
        "Two body distribution mods have rules for the same characters. The winner is named in the message (higher priority, then the more specific rule, then the mod later in your load order). Neither mod is turned off.",
        ["Nothing to do if the result is what you want.",
         "To let the other mod win, move it lower in your mod manager's load order.",
         "`actor explain` in the in-game console shows which mod and rule chose a character's body."],
        "Target templates or tags as narrowly as you can, and use `priority` only for deliberate overrides."),
    help!("FX-E611", Player, "Two mods both claim the same characters exclusively",
        "Two mods each say they must be the only one choosing these characters' bodies. One claim is refused; the message names both mods.",
        ["Choose one of the two mods and disable the other, or exclude the shared characters from one of them.",
         "Look on both mods' Nexus pages for a compatibility note.",
         REPORT],
        "Claim actors exclusively only when your mod cannot work alongside another; check `fablex.bodies.get` before assigning."),
    help!("FX-W612", Player, "A saved body choice names a body that is no longer installed",
        "Your save remembers a body chosen for a character, but the mod that provided that body is not installed. The character shows the game's own body. Nothing is lost: reinstall the mod and the choice comes back.",
        ["Reinstall the body mod named in the message, or choose a new body for that character in the framework mod's menu."],
        ""),
    help!("FX-I613", Status, "A character is on your exclusion list",
        "FableExt keeps every body, tag rule and character mod away from this character because your exclusion list (FableExtMods/_user/character_exclusions.json) names it, its template or one of its tags.",
        [],
        ""),
    help!("FX-I001", Status, "FableExt started (stage 0)",
        "The proxy DLL loaded FableExt, read its config and checked your mods. If you see this line, the install is working.", [], ""),
    help!("FX-I002", Status, "Game version identified",
        "FableExt recorded which game version you have.", [], ""),
    help!("FX-I003", Status, "FableExt is fully running (stage 1)",
        "Scripts and DLL mods are loaded.", [], ""),
    help!("FX-I004", Status, "The game world is ready",
        "Mods received their \"world ready\" event.", [], ""),
    help!("FX-I005", Status, "Mods were reloaded without a broken DLL mod",
        "A DLL mod failed to load, so FableExt rebuilt the mod set without it. See the FX-E407 line for which mod.", [], ""),
    help!("FX-I006", Status, "The game exited",
        "FableExt logged the game's exit code and how far it got.", [], ""),
    help!("FX-I007", Status, "The game replaced the crash handler; FableExt put its own back on top",
        "Normal. FableExt writes its crash report first and then lets the game's own handler run.", [], ""),
    help!("FX-I010", Status, "Loading a mod's DLL", "Normal.", [], ""),
    help!("FX-I020", Status, "A script mod was reloaded", "Normal while a mod author is working on a mod.", [], ""),
    help!("FX-I030", Status, "Mod save data written", "Normal; it happens each time the game saves.", [], ""),
    help!("FX-I031", Status, "Mod save data loaded", "Normal; it happens each time a save is loaded.", [], ""),
    help!("FX-I032", Status, "Saved data for characters that are gone was cleaned up",
        "Normal. Mods' notes about characters that no longer exist in your world were removed when the game saved.", [], ""),
    help!("FX-I033", Status, "Saved data of an uninstalled mod was removed",
        "Normal. A mod you removed some time ago left data in your saves; after enough saves without it, that data was cleaned up.", [], ""),
    help!("FX-I034", Status, "Mod save data re-paired by save content",
        "The save file was renamed, copied, or rotated, so FableExt matched it to the co-save in the same folder written for those exact save bytes.", [], ""),
    help!("FX-I035", Status, "Interrupted mod save data adopted on load",
        "A previous save was interrupted after writing its pending co-save. FableExt verified the timestamps and bound that pending co-save to this save on load.", [], ""),
    help!("FX-W036", Player, "Mod save data does not match this save's bytes",
        "The slot's .fablex co-save was written for different save bytes (for example, the save was replaced or copied without its matching co-save). FableExt followed `[cosave] on_unpaired` and notified mods via `fablex.cosave.pairing()`.",
        ["When backing up saves or moving them to another PC, copy the folder FableExtMods/_saves too.",
         "Set `on_unpaired = \"start_empty\"` under `[cosave]` in FableExtMods/_config/fablex.toml if you prefer fresh mod state instead of loading stale data."],
        "Check `fablex.cosave.pairing()` or the `pairing` field of `fablex.game.loaded` to handle `\"stale\"` co-saves safely."),
    help!("FX-W037", Player, "Old parked mod save data was evicted to stay under the size limit",
        "Uninstalled mods' parked co-save data grew past `[cosave] parked_bytes_max` (16 MiB by default), so FableExt evicted the least-recently-seen uninstalled mod's parked data.",
        ["If you plan to reinstall removed mods later and want a larger buffer, raise `parked_bytes_max` under `[cosave]` in FableExtMods/_config/fablex.toml."],
        "Keep co-save payloads compact so parked data stays well within the shared 16 MiB budget."),
    help!("FX-I040", Status, "The in-game self-test is on",
        "A test setting is on. Players should not see this.",
        ["Set `enabled = false` under `[selftest]` in FableExtMods/_config/fablex.toml."], ""),
    help!("FX-I050", Status, "The in-game console is ready", "The message names the key that opens it.", [], ""),
    help!("FX-I051", Status, "The object explorer is ready", "The message names the key that opens it.", [], ""),
    help!("FX-I060", Status, "FableExt hooked a game save, load, world-loaded or update function",
        "Normal. Mod save data and world-ready events now come straight from the game.", [], ""),
    help!("FX-W001", Player, "FableExt is staying off inside this program",
        "The program that loaded FableExt is not the game (for example a launcher or crash reporter), or it is not in `boot.allowed_exes`. That is normal for helper programs.",
        ["If this names the game's own .exe, fix or remove `allowed_exes` under `[boot]` in FableExtMods/_config/fablex.toml."],
        ""),
    help!("FX-W002", Status, "The game's .exe has no version number",
        "Mods that only support certain game versions cannot be checked, so they all load.", [], ""),
    help!("FX-W003", Player, "FableExt never saw the game draw a frame",
        "Scripts will not run. This usually means another overlay or graphics wrapper got in the way, or the game is not using DirectX 12.",
        ["Turn off other overlays and graphics wrappers (ReShade, dxgi.dll / d3d12.dll mods) and try again.", REPORT_FABLEXT],
        ""),
    help!("FX-W004", Status, "The runtime setting was not used",
        "`[core] runtime` in FableExtMods/_config/fablex.toml has a value that isn't \"fablex\" or \"sledgehammer\". FableExt runs on the default (\"sledgehammer\"), and mods work as usual.",
        ["Remove `runtime` under `[core]` in FableExtMods/_config/fablex.toml, or set it to \"sledgehammer\"."],
        ""),
    help!("FX-W005", Player, "The settings file has a mistake",
        "FableExt could not read FableExtMods/_config/fablex.toml, so it runs with its default settings, or the file has a setting that FableExt does not know, which does nothing. The message says which. Mods work as usual.",
        ["Open FableExtMods/_config/fablex.toml in Notepad and fix the line named in the message. If it suggests a name, use that one. Text needs \"quotes\"; true, false and numbers don't.",
         "Not sure what is wrong? Rename the file; FableExt makes a new one with the default settings at the next start."],
        ""),
    help!("FX-W050", Player, "The console hotkey setting is invalid",
        "The key in `ui.console_hotkey` is not valid or is already used, so the default key (Grave / `~`) is used.",
        ["Fix `console_hotkey` under `[ui]` in FableExtMods/_config/fablex.toml, for example \"F1\"."],
        ""),
    help!("FX-W051", Player, "The object explorer hotkey setting is invalid",
        "The key in `ui.explorer_hotkey` is not valid or is already used, so the default key (F9) is used.",
        ["Fix `explorer_hotkey` under `[ui]` in FableExtMods/_config/fablex.toml, for example \"F8\"."],
        ""),
    help!("FX-W060", Status, "FableExt could not safely handle mod save data",
        "FableExt could not verify a recovery marker or pending co-save, hook a save or load function, identify the save file, or capture mod data before another world loaded. An unknown load path pauses new mod saves until a load identifies the file. A failed inventory operation pauses new saves until a successful reload. An incomplete mod scan only defers cleanup of inactive owners. Repair the mod folder layout, permissions or links and restart to resume cleanup.",
        ["For recovery or pending file warnings, use another slot and follow https://fablex.dev/getting-started/troubleshooting/#protect-saves-during-recovery",
         REPORT_FABLEXT],
        ""),
    help!("FX-W070", Player, "The game was updated and FableExt's ID table has not caught up",
        "Fable updated itself to a version this FableExt release does not list yet. FableExt searched for the game code it needs; mods that need code it could not find are switched off, and the rest keep working.",
        ["Check the supported game versions and the new ID table at https://fablex.dev/getting-started/game-updates/.",
         "Install the new ID table (or FableExt update) when it is out; you do not need to reinstall your mods.",
         "To avoid this next time, set Steam to update Fable only when you launch it, and launch through Steam offline mode until FableExt supports the update."],
        ""),
    help!("FX-W080", Player, "FableExt skipped native mods because the last starts did not finish",
        "The last two game starts crashed or closed before the first frame finished with mods loaded, so FableExt's boot-loop guard automatically skipped native (DLL) plugins on this launch to get you back into the game. If that start does not finish either, the next one runs without any mods and without the in-game overlay. One healthy start clears the guard.",
        ["Run `fablex doctor` to see if a crash report blames a specific native mod.",
         "Disable or update recently installed native (DLL) mods, then start the game once to clear the guard automatically."],
        ""),
    help!("FX-W081", Player, "Boot safe mode is active (mods or native plugins skipped)",
        "FableExt started with `[boot] safe_mode` or `Start-FableExt-SafeMode.cmd` active, so all mods (`no_mods`) or native plugins (`no_native`) were skipped for this session.",
        ["In `no_mods`, use a separate save slot. Before restarting, check for FX-W060 and follow https://fablex.dev/getting-started/troubleshooting/#protect-saves-during-recovery",
         "The safe mode launcher applies once. For persistent safe mode, set `safe_mode = \"off\"` under `[boot]` in FableExtMods/_config/fablex.toml."],
        ""),
    help!("FX-W090", Status, "Some log lines were dropped during a logging burst",
        "The background log writer queue filled up while mods or the runtime logged heavily, so excess lines were dropped instead of stalling the game's render thread.",
        ["Nothing to do unless you are debugging a chatty mod."],
        "Avoid logging every frame inside `on_tick`; log state transitions or gate debug logging behind a config flag."),
    help!("FX-W091", Status, "The session log reached its size cap",
        "FableExtMods/_runtime/logs/fablex.jsonl reached its per-session byte limit, so further log lines are suppressed until the next launch.",
        ["Check earlier lines in fablex.jsonl to see which mod is logging repeatedly."],
        "Avoid logging every frame inside `on_tick`."),
    help!("FX-W110", Author, "A mod published an API it did not declare",
        "The API works, but other mods cannot list it as a requirement. Nothing changes for your game.",
        ["Nothing to do as a player."],
        "Add the interface name and version to `provides` in manifest.json."),
    help!("FX-W111", Author, "A mod's API call failed",
        "One mod asked another for something and the answering mod hit an error. Both keep running; the feature that asked may not work.",
        ["If a feature stops working, update both mods named in the message.", REPORT],
        "Check the error in the log; validate arguments in your handlers and return clear errors."),
    help!("FX-W405", Status, "A native plugin's error was handled, so it is not blamed",
        "A native plugin hit an error, but the game or FableExt handled it and kept running. FableExt no longer blames that plugin, so a later, unrelated crash is not pinned on it.",
        [],
        "If you see this often, the plugin is faulting inside a guarded call: check `recent_logs.jsonl` for what ran just before."),
    help!("FX-W406", Author, "A native plugin links the Visual C++ runtime dynamically",
        "The native plugin imports `VCRUNTIME140*.dll` or `MSVCP140*.dll`. Players without the matching Visual C++ Redistributable installed will fail to load it with Windows error 126.",
        ["If this mod fails to load, install the Microsoft Visual C++ 2015-2022 Redistributable (x64), or ask the mod author to rebuild with static CRT."],
        "Link the CRT statically: use `/MT` (`CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`) for C++ plugins or `-C target-feature=+crt-static` for Rust plugins."),
    help!("FX-W410", Author, "A Lua mod took too long in one frame",
        "That frame's work for the mod was cut short. The mod keeps running; three of these close together pause it for a while (FX-W430), and if it keeps happening it is turned off (FX-E402).",
        ["If your game stutters, try disabling the mod named in the message."],
        "Move the long loop into `fablex.task`. A task is paused at the limit and continues in the next frame."),
    help!("FX-W411", Author, "A Lua mod is slow, so it runs less often",
        "To keep your frame rate up, FableExt now runs this mod every 2nd, 4th or 8th frame.",
        ["Nothing to do unless the mod misbehaves; then disable it or report it."],
        "Profile your `on_tick` and move heavy work into tasks."),
    help!("FX-I411", Status, "A slowed-down Lua mod is fast again", "Normal.", [], ""),
    help!("FX-W412", Status, "Lua mods used the whole frame budget",
        "Some script mods ran a frame late. Normal with many script mods; only a problem if you notice stutter.",
        ["If the game stutters, try disabling script mods one at a time."],
        ""),
    help!("FX-W413", Author, "A native plugin is slow",
        "The named mod's native plugin has used more time per frame than `lua.slow_mod_ms` (1 ms by default) for 120 frames in a row. FableExt only reports this: it cannot run a native plugin less often. Shown once per session.",
        ["If your game stutters, try disabling the mod named in the message."],
        "Run `perf` in the console: it shows your average, last and peak time per frame and which call was slowest. Time inside your own hooks is not included."),
    help!("FX-I414", Status, "The game calls a hooked function from several threads",
        "Normal. A Lua mod changes a game function that the game calls from more than one of its threads.",
        [],
        ""),
    help!("FX-W414", Author, "A Lua mod missed some game calls",
        "The named mod changes a game function, but other Lua code was running when the game called it. Those calls went on without the mod's change.",
        ["Nothing to do unless the mod misbehaves; then report the log to its author."],
        "Run `hooks` in the console to see how many calls were skipped. Keep callbacks short, move heavy work into tasks, and don't hook functions that the game calls thousands of times per frame."),
    help!("FX-W415", Author, "A Lua function looks like a callback but is never called",
        "FableExt calls a mod's callbacks by their exact global name. The named function has a different name, or is `local`, so its code never runs.",
        ["Nothing to do. Report it to the mod's author if a feature of the mod seems to be missing."],
        "Use the exact name from the message, such as `on_world_ready` or `on_tick`, without `local` in front. If it is your own function, call it somewhere or give it a name that does not look like a callback."),
    help!("FX-W420", Author, "A mod exceeded a co-save data limit",
        "The mod's save data per character, or in total, hit FableExt's limit, so that write was refused. Your saves are fine.",
        ["If a mod misbehaves, report it. Advanced: limits are `actor_limit_kib`, `mod_actor_limit_mib` and `mod_total_limit_mib` under `[cosave]` in FableExtMods/_config/fablex.toml."],
        "Use the perf console command to inspect actor and combined usage. Remove obsolete keys or shrink stored values."),
    help!("FX-W430", Author, "A mod was temporarily suspended after repeated errors",
        "The supervisor paused the named mod for a short window after repeated faults so the rest of the game keeps running. Its registrations and co-save data are kept and it will resume automatically.",
        ["Keep playing; if the mod keeps causing trouble, update or disable it and report the log to its author."],
        "Check the preceding fault entries in `_runtime/logs/fablex.jsonl` and fix the recurring error, invalid call, or slow run."),
    help!("FX-I430", Status, "A suspended mod resumed running",
        "The mod's temporary suspension window ended and the supervisor resumed its callbacks and pipeline handlers.",
        [],
        ""),
    help!("FX-W431", Author, "A mod asset file was refused or disabled as suspected",
        "FableExt skipped mounting one asset file because its content did not match its file extension or because it was served right before three consecutive crashes. The rest of the mod keeps running and the game reads its own copy of that file.",
        ["Update the mod, or run `fablex doctor --reset-asset-strikes` to try the file again."],
        "Re-export the named asset in the expected ForzaTech format and verify it with `fablex check`."),
    help!("FX-W432", Author, "A mod is off because its plugin crashed the game",
        "The native plugin (DLL) of the named mod crashed the game in an earlier session, so FableExt left the mod out, together with the mods that need it. It loads again on its own when the mod, FableExt or the game is updated.",
        ["Update the mod, or send its author the crash report from FableExtMods/_runtime/crash_reports.", "To try it as it is, switch it on in the Mod Status page of the F10 menu, or run `fablex mods enable <mod_id>`, and restart the game.", "To stop FableExt from doing this, set `skip_crashed_plugins = false` under `[safety]` in FableExtMods/_config/fablex.toml."],
        "Open `crash.dmp` from the report named in the log and fix the fault. A rebuilt DLL loads again at once."),
];

/// Looks up a code, case-insensitively (`fx-e304` works).
#[must_use]
pub fn lookup(code: &str) -> Option<&'static CodeHelp> {
    let wanted = code.trim();
    CATALOG.iter().find(|h| h.code.eq_ignore_ascii_case(wanted))
}

/// Where the full error-code list lives on the docs site.
pub const DOCS_URL: &str = "https://fablex.dev/reference/error-codes/";

/// Formats one entry for a terminal.
#[must_use]
pub fn format_text(help: &CodeHelp) -> String {
    let mut out = format!("{}: {}\n\n{}\n", help.code, help.title, help.meaning);
    if !help.player_steps.is_empty() {
        out.push_str("\nWhat you can do:\n");
        for (i, step) in help.player_steps.iter().enumerate() {
            out.push_str(&format!("  {}. {step}\n", i + 1));
        }
    }
    if !help.author_fix.is_empty() {
        out.push_str(&format!("\nFor the mod's author: {}\n", help.author_fix));
    }
    out.push_str(&format!("\nMore help: {DOCS_URL}\n"));
    out
}

/// Markdown for the docs page section between the generated-block markers.
#[must_use]
pub fn catalog_markdown() -> String {
    let mut out = String::new();
    for help in CATALOG {
        out.push_str(&format!(
            "### `{}`: {}\n\n{}\n\n",
            help.code, help.title, help.meaning
        ));
        for (i, step) in help.player_steps.iter().enumerate() {
            out.push_str(&format!("{}. {step}\n", i + 1));
        }
        if !help.player_steps.is_empty() {
            out.push('\n');
        }
        if !help.author_fix.is_empty() {
            out.push_str(&format!("*For the mod's author:* {}\n\n", help.author_fix));
        }
    }
    out.trim_end().to_owned() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn codes_are_unique_and_well_formed() {
        let mut seen = BTreeSet::new();
        for h in CATALOG {
            assert!(seen.insert(h.code), "duplicate {}", h.code);
            let ok = h.code.len() == 7
                && h.code.starts_with("FX-")
                && matches!(h.code.as_bytes()[3], b'E' | b'W' | b'I')
                && h.code[4..].bytes().all(|b| b.is_ascii_digit());
            assert!(ok, "malformed code {}", h.code);
            assert!(
                !h.title.is_empty() && !h.meaning.is_empty(),
                "{} needs text",
                h.code
            );
            if h.audience != Audience::Status {
                assert!(!h.player_steps.is_empty(), "{} needs player steps", h.code);
            }
        }
    }

    #[test]
    fn lookup_is_case_insensitive() {
        assert_eq!(lookup("fx-e304").map(|h| h.code), Some("FX-E304"));
        assert!(lookup("FX-E999").is_none());
    }

    #[test]
    fn every_scene_error_code_has_help() {
        for code in fablex_scene::ErrorCode::ALL {
            assert!(
                lookup(code.as_str()).is_some(),
                "no help for {}",
                code.as_str()
            );
        }
    }
}
