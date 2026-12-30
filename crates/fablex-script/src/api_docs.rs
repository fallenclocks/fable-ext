//! Generated Lua API reference pages (`docs/src/content/docs/reference/lua/*.md`).
//!
//! Signatures, descriptions, argument types and limits come from the LuaLS stubs (through
//! [`crate::api_json::lua_api`]), so the pages cannot drift from autocomplete or the runtime.
//! What the stubs do not hold, the errors a function raises and a short example, comes from
//! `docs/lua-api-notes.toml`, keyed by function path. The `lua_reference_docs` test fails when
//! the committed pages differ from what this module generates, and runs every example in the
//! mock game.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Deserialize;

use crate::api_json::{lua_api, LuaApi, LuaClass, LuaFunction};

/// Hand-written notes for one function, from `docs/lua-api-notes.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionNote {
    /// What makes the function raise a Lua error, in a sentence or two.
    #[serde(default)]
    pub errors: Option<String>,
    /// A short Lua example. It must run in the mock game unless `run` is false.
    #[serde(default)]
    pub example: Option<String>,
    /// `false` when the example needs something the mock game lacks (for example a real
    /// address table). Defaults to `true`.
    #[serde(default)]
    pub run: Option<bool>,
}

/// One generated page.
#[derive(Debug, Clone)]
pub struct ReferencePage {
    /// File name under `reference/lua/`, such as `config.md`.
    pub file: String,
    /// Docs slug, such as `reference/lua/config`.
    pub slug: String,
    /// Sidebar label.
    pub label: String,
    /// Full Markdown text.
    pub markdown: String,
    /// Listed in the sidebar's collapsed group for features that Fable doesn't have yet.
    pub experimental: bool,
}

struct PageSpec {
    file: &'static str,
    label: &'static str,
    title: &'static str,
    /// Function paths under this prefix belong to the page (`fablex.config.`).
    prefix: &'static str,
    intro: &'static str,
}

static PAGES: &[PageSpec] = &[
    PageSpec {
        file: "fablex",
        label: "fablex: timers, tasks & lifecycle",
        title: "fablex: timers, tasks and lifecycle",
        prefix: "fablex.",
        intro: "Functions directly on the `fablex` global, and the lifecycle functions your script can define. `fablex` is a global in every script, so you don't need to `require` it.\n\n**Threading:** All lifecycle globals (`on_init`, `on_world_pre_init`, `on_world_ready`, `on_tick`, `on_reload`, `on_save`, `on_load`, `on_shutdown`), event handlers, timers, tasks, and UI callbacks run on the **frame thread**. Don't rely on which OS thread that is. It is the game's update thread when the ID table has `game.update`, and otherwise the one that calls DX12 `Present`. A mod's callbacks run one at a time, and a mod must not keep a raw game pointer from one callback to the next. \n\nCallbacks of [`fablex.addr.hook`](/reference/lua/addr/#fablexaddrhook) are different: they run on whichever thread calls the game function. FableExt lets one thread at a time run Lua, so they never race your other code, but other callbacks may run while `original()` does. On another thread than the frame thread, `fablex.events.emit` delivers the event at the start of the next frame, and `fablex.interop.call`, `fablex.contracts.ask`, `fablex.leases.acquire` and `fablex.act` refuse. Do such work with `fablex.after(0, fn)`.\n\n**Writes take effect at the next commit point.** Today that is at once, but later it may be the end of the frame. A function that changes game state reports whether the change was accepted, and a mod must not rely on reading its own write back inside the same callback.",
    },
    PageSpec {
        file: "log",
        label: "fablex.log",
        title: "fablex.log",
        prefix: "fablex.log.",
        intro: "Writes to this mod's log. Lines go to `FableExtMods/_runtime/logs/`, the in-game console and `fablex run` output, tagged with your mod ID.",
    },
    PageSpec {
        file: "config",
        label: "fablex.config",
        title: "fablex.config",
        prefix: "fablex.config.",
        intro: "This mod's settings: `config.defaults.toml` shipped in the mod, merged with the player's overrides in `FableExtMods/_config/<mod_id>.toml`. See [Mod settings menu](/reference/settings-menu/).",
    },
    PageSpec {
        file: "cosave",
        label: "fablex.cosave",
        title: "fablex.cosave",
        prefix: "fablex.cosave.",
        intro: "Data kept with each game save, in a `.fablex` file in `FableExtMods/_saves`. Values are JSON-like: nil, booleans, numbers, strings and tables of those. Values you set are written to disk when the game saves. If the player loads an older save, they go back with it, and values set after the last save are lost when the game closes.",
    },
    PageSpec {
        file: "events",
        label: "fablex.events",
        title: "fablex.events",
        prefix: "fablex.events.",
        intro: "A message bus shared by every mod, Lua and native. Prefix topics with your mod ID (`my_mod:thing_happened`).",
    },
    PageSpec {
        file: "hooks",
        label: "fablex.hooks",
        title: "fablex.hooks",
        prefix: "fablex.hooks.",
        intro: "Runs a function at a named point in the game loop. Only `tick`, `world_pre_init` and `world_ready` fire on today's builds. The other hook points belong to the parked RPG domains.",
    },
    PageSpec {
        file: "pipeline",
        label: "fablex.pipeline",
        title: "fablex.pipeline",
        prefix: "fablex.pipeline",
        intro: "Lets several mods change the same number, such as a price or the damage of a hit. The changes are applied in a fixed order: `validate`, `override`, `add`, `multiply`, `clamp`, then `after`. The load order makes no difference to `add`, `multiply` and `clamp`. Handlers up to `clamp` may only work out a value and must not change anything else. Use `after` to act on the final value.",
    },
    PageSpec {
        file: "mod",
        label: "fablex.mod",
        title: "fablex.mod",
        prefix: "fablex.mod.",
        intro: "Information about the loaded mods, for optional integrations with other mods.",
    },
    PageSpec {
        file: "interop",
        label: "fablex.interop",
        title: "fablex.interop",
        prefix: "fablex.interop.",
        intro: "Versioned interfaces that framework mods publish and other mods call. See [Expose a framework API](/cookbook/expose-a-framework-api/).",
    },
    PageSpec {
        file: "contracts",
        label: "fablex.contracts",
        title: "fablex.contracts",
        prefix: "fablex.contracts.",
        intro: "Lets a mod ask a question that any installed mod can answer. The answers are combined by a fixed rule, and you get a neutral value when no mod answers. See [Shared contracts & actuators](/reference/contracts/).",
    },
    PageSpec {
        file: "act",
        label: "fablex.act",
        title: "fablex.act",
        prefix: "fablex.act.",
        intro: "Functions that change the game world, such as adding gold or spawning an item. Each call checks its arguments and returns whether the change was accepted. `persistence` in the result says where the change is kept: in the game's save (`vanilla_state`), in the mod's co-save (`mod_state`) or nowhere (`ephemeral`). See [Shared contracts & actuators](/reference/contracts/).",
    },
    PageSpec {
        file: "player",
        label: "fablex.player",
        title: "fablex.player",
        prefix: "fablex.player.",
        intro: "The player character, for cheat and balance mods. Call `is_available()` first: until the game build is mapped it returns false and every other function raises an error. See [Write a cheat mod](/cookbook/write-a-cheat-mod/).",
    },
    PageSpec {
        file: "inventory",
        label: "fablex.inventory",
        title: "fablex.inventory",
        prefix: "fablex.inventory.",
        intro: "The player's items. Item IDs are `<namespace>:<name>` strings (`fable:health_potion`); base-game IDs are placeholders until the game build is mapped. Call `is_available()` first.",
    },
    PageSpec {
        file: "content",
        label: "fablex.content",
        title: "fablex.content",
        prefix: "fablex.content.",
        intro: "New items that mods declare in `content/*.json`, read-only. A framework mod uses `list{ext = ...}` to find the records carrying its keys. See [New items and files](/reference/new-content/).",
    },
    PageSpec {
        file: "stats",
        label: "fablex.stats",
        title: "fablex.stats",
        prefix: "fablex.stats.",
        intro: "The player's stats, named like items (`fable:strength`). Call `is_available()` first.",
    },
    PageSpec {
        file: "residents",
        label: "fablex.residents",
        title: "fablex.residents",
        prefix: "fablex.residents.",
        intro: "The people who live in the world, read-only: names, jobs, homes, opinions and whatever else is mapped for the running game build. Call `is_available()` first. See [Residents and settlements](/reference/address-library/#residents-and-settlements) for how they are mapped.",
    },
    PageSpec {
        file: "settlements",
        label: "fablex.settlements",
        title: "fablex.settlements",
        prefix: "fablex.settlements.",
        intro: "Towns and villages, read-only, with each reputation of the player under its own name. Call `is_available()` first.",
    },
    PageSpec {
        file: "addr",
        label: "fablex.addr",
        title: "fablex.addr",
        prefix: "fablex.addr.",
        intro: "Stable address IDs and hooks on game functions. A script may only use IDs listed in its manifest's `requires_ids`. See [Address library & hooks](/reference/address-library/).",
    },
    PageSpec {
        file: "world",
        label: "fablex.world",
        title: "fablex.world",
        prefix: "fablex.world.",
        intro: "The in-game clock: time of day, day count and a callback when the player sleeps or waits. This is not the parked `fablex.domains.world`. Call `is_available()` first.",
    },
    PageSpec {
        file: "ui",
        label: "fablex.ui",
        title: "fablex.ui",
        prefix: "fablex.ui.",
        intro: "Overlay windows for Lua mods. `create_window` returns a window object whose methods are listed below. This is not the parked `fablex.domains.ui`. Experimental until the day-one runbook has run on the real game (see the [stability policy](/reference/stability/)). See [Overlay windows](/reference/overlay-windows/#lua-mod-windows).",
    },
    PageSpec {
        file: "input",
        label: "fablex.input",
        title: "fablex.input",
        prefix: "fablex.input.",
        intro: "Runs your code when the player presses a hotkey declared in `manifest.json` (`keybinds`). If the player has chosen another key, it is read from `keybinds.<id>` (or `<id>`) in `FableExtMods/_config/<mod_id>.toml`. Hotkeys do nothing while the overlay has the keyboard.",
    },
    PageSpec {
        file: "leases",
        label: "fablex.leases",
        title: "fablex.leases",
        prefix: "fablex.leases.",
        intro: "Exclusive control of one thing (an actor, the camera, input, time scale) so two mods do not fight over it. A refused request names the mod that holds it. See [Actor control leases](/reference/leases/).",
    },
    PageSpec {
        file: "actors",
        label: "fablex.actors",
        title: "fablex.actors",
        prefix: "fablex.actors.",
        intro: "Handles to actors in the world, for the character, body and morph APIs. See [Character data](/reference/character-data/#lua-api).",
    },
    PageSpec {
        file: "tags",
        label: "fablex.tags",
        title: "fablex.tags",
        prefix: "fablex.tags.",
        intro: "Tags on actors and items, from `character/tags.json`. See [Character data](/reference/character-data/#lua-api).",
    },
    PageSpec {
        file: "bodies",
        label: "fablex.bodies",
        title: "fablex.bodies",
        prefix: "fablex.bodies.",
        intro: "Body packages that mods declare in `character/bodies.json`, and assigning them to actors. See [Character data](/reference/character-data/#lua-api).",
    },
    PageSpec {
        file: "morphs",
        label: "fablex.morphs",
        title: "fablex.morphs",
        prefix: "fablex.morphs.",
        intro: "Smooth body shape channels that mods declare in `character/morphs.json`. Every mod's value on a channel is added up. See [Smooth body morphing](/cookbook/smooth-body-morphing/).",
    },
    PageSpec {
        file: "domains",
        label: "fablex.domains (parked)",
        title: "fablex.domains (parked)",
        prefix: "fablex.domains.",
        intro: "The six RPG domains. They are parked for launch (`0.x-experimental`): each one is a table that is `nil` when the game build does not offer it, which is every build today. Check for `nil` instead of listing a domain in `required_domains`. See [RPG domains](/reference/rpg-domains/).",
    },
];

const GENERATED_NOTE: &str = "<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->";

/// Which page a function path belongs to: the most specific prefix wins.
fn page_of(path: &str) -> &'static PageSpec {
    PAGES
        .iter()
        .filter(|p| path.starts_with(p.prefix))
        .max_by_key(|p| p.prefix.len())
        .expect("every path starts with fablex.")
}

/// Every function a page documents, including `:` methods of classes returned on it
/// (expanded transitively, e.g. `fablex.pipeline` -> `FablexPipeline` -> `FablexPipelineHandle`).
fn page_functions<'a>(api: &'a LuaApi, spec: &PageSpec) -> Vec<&'a LuaFunction> {
    let mut out: Vec<&LuaFunction> = api
        .functions
        .iter()
        .filter(|f| page_of(&f.path).file == spec.file)
        .collect();
    let mut returned: BTreeSet<String> = out
        .iter()
        .flat_map(|f| f.returns.iter().flat_map(|r| class_names(&r.ty)))
        .collect();
    let mut added_classes: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut grew = false;
        for class in &api.classes {
            if returned.contains(&class.name) && added_classes.insert(class.name.clone()) {
                for method in &class.methods {
                    out.push(method);
                    for r in &method.returns {
                        for name in class_names(&r.ty) {
                            returned.insert(name);
                        }
                    }
                }
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    out
}

/// `Fablex*` names that appear in a LuaLS type.
fn class_names(ty: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = ty.as_bytes();
    let mut i = 0;
    while let Some(pos) = ty[i..].find("Fablex") {
        let start = i + pos;
        let mut end = start;
        while end < bytes.len() && (bytes[end] == b'_' || bytes[end].is_ascii_alphanumeric()) {
            end += 1;
        }
        let boundary = start == 0 || !(bytes[start - 1].is_ascii_alphanumeric());
        if boundary {
            out.push(ty[start..end].to_owned());
        }
        i = end;
    }
    out
}

fn code(text: &str) -> String {
    format!("`{text}`")
}

/// Inline code inside a Markdown table cell: pipes must be escaped so GFM
/// does not split the cell.
fn code_cell(text: &str) -> String {
    format!("`{}`", text.replace('|', "\\|"))
}

/// Table cells cannot hold line breaks.
fn cell(text: &str) -> String {
    text.replace('\n', " ").replace('|', "\\|")
}

fn signature_line(f: &LuaFunction) -> String {
    let mut s = f.signature.clone();
    for p in &f.params {
        if p.optional {
            s = s.replace(&format!("({}", p.name), &format!("({}?", p.name));
            s = s.replace(&format!(", {}", p.name), &format!(", {}?", p.name));
        }
    }
    let rets: Vec<String> = f
        .returns
        .iter()
        .map(|r| {
            if r.name.is_empty() {
                r.ty.clone()
            } else {
                format!("{}: {}", r.name, r.ty)
            }
        })
        .collect();
    if !rets.is_empty() {
        let _ = write!(s, " -> {}", rets.join(", "));
    }
    s
}

fn anchor(path: &str) -> String {
    path.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// `flag_experimental` marks an experimental function on a page that is not experimental itself.
fn write_function(
    out: &mut String,
    f: &LuaFunction,
    note: Option<&FunctionNote>,
    flag_experimental: bool,
) {
    let _ = writeln!(out, "## `{}`\n", f.path);
    let _ = writeln!(out, "```text\n{}\n```\n", signature_line(f));
    if flag_experimental {
        out.push_str("**Experimental:** does nothing in Fable yet and returns `unavailable` there (see [Experimental features](/reference/experimental/)).\n\n");
    }
    if !f.description.is_empty() {
        let _ = writeln!(out, "{}\n", f.description);
    }
    if !f.params.is_empty() {
        out.push_str("| Argument | Type | Notes |\n| :--- | :--- | :--- |\n");
        for p in &f.params {
            let mut notes = Vec::new();
            if p.optional {
                notes.push("optional".to_owned());
            }
            if !p.description.is_empty() {
                notes.push(cell(&p.description));
            }
            let _ = writeln!(
                out,
                "| `{}` | {} | {} |",
                p.name,
                code_cell(&p.ty),
                notes.join("; ")
            );
        }
        out.push('\n');
    }
    if !f.returns.is_empty() {
        let rets: Vec<String> = f
            .returns
            .iter()
            .map(|r| {
                let mut s = code(&r.ty);
                if !r.name.is_empty() {
                    let _ = write!(s, " {}", r.name);
                }
                if !r.description.is_empty() {
                    let _ = write!(s, " ({})", r.description);
                }
                s
            })
            .collect();
        let _ = writeln!(out, "**Returns:** {}\n", rets.join(", "));
    }
    if let Some(errors) = note.and_then(|n| n.errors.as_deref()) {
        let _ = writeln!(out, "**Errors:** {}\n", errors.trim());
    }
    if let Some(example) = note.and_then(|n| n.example.as_deref()) {
        let _ = writeln!(out, "```lua\n{}\n```\n", example.trim_end());
    }
}

fn write_class(out: &mut String, class: &LuaClass, api: &LuaApi) {
    let _ = writeln!(out, "### `{}`\n", class.name);
    if !class.description.is_empty() {
        let _ = writeln!(out, "{}\n", class.description);
    }
    if !class.fields.is_empty() {
        out.push_str("| Field | Type | Notes |\n| :--- | :--- | :--- |\n");
        for field in &class.fields {
            let mut notes = Vec::new();
            if field.optional {
                notes.push("may be nil".to_owned());
            }
            if !field.description.is_empty() {
                notes.push(cell(&field.description));
            }
            let _ = writeln!(
                out,
                "| `{}` | {} | {} |",
                field.name,
                code_cell(&field.ty),
                notes.join("; ")
            );
        }
        out.push('\n');
    }
    if !class.methods.is_empty() {
        let names: Vec<String> = class
            .methods
            .iter()
            .map(|m| format!("[`{}`](#{})", m.path, anchor(&m.path)))
            .collect();
        let _ = writeln!(out, "Methods: {}\n", names.join(", "));
    }
    let _ = api;
}

/// Types a page's functions mention, with the classes and aliases they mention in turn.
fn page_types(api: &LuaApi, functions: &[&LuaFunction]) -> (Vec<LuaClass>, Vec<String>) {
    let table_classes: BTreeSet<&str> = api
        .classes
        .iter()
        .filter(|c| c.path.is_some() || c.name == "FablexApi")
        .map(|c| c.name.as_str())
        .collect();
    let mut wanted: Vec<String> = Vec::new();
    for f in functions {
        for ty in f
            .params
            .iter()
            .map(|p| p.ty.as_str())
            .chain(f.returns.iter().map(|r| r.ty.as_str()))
        {
            wanted.extend(class_names(ty));
        }
    }
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    let mut aliases = Vec::new();
    let mut i = 0;
    while i < wanted.len() {
        let name = wanted[i].clone();
        i += 1;
        if !seen.insert(name.clone()) || table_classes.contains(name.as_str()) {
            continue;
        }
        if let Some(class) = api.classes.iter().find(|c| c.name == name) {
            for field in &class.fields {
                wanted.extend(class_names(&field.ty));
            }
            classes.push(class.clone());
        } else if api.aliases.iter().any(|a| a.name == name) {
            aliases.push(name);
        }
    }
    (classes, aliases)
}

fn write_alias(out: &mut String, api: &LuaApi, name: &str) {
    let Some(alias) = api.aliases.iter().find(|a| a.name == name) else {
        return;
    };
    let _ = writeln!(out, "### `{}`\n", alias.name);
    if alias.values.is_empty() {
        let _ = writeln!(out, "{}\n", code(&alias.ty));
    } else {
        let values: Vec<String> = alias.values.iter().map(|v| code(v)).collect();
        let _ = writeln!(out, "One of: {}\n", values.join(", "));
    }
}

/// Generates every reference page, the index first, from the live API and `notes`.
#[must_use]
pub fn generate_lua_reference(notes: &BTreeMap<String, FunctionNote>) -> Vec<ReferencePage> {
    generate_from(&lua_api(), notes)
}

fn generate_from(api: &LuaApi, notes: &BTreeMap<String, FunctionNote>) -> Vec<ReferencePage> {
    let mut pages = Vec::new();
    let mut index = format!(
        "---\ntitle: Lua API reference\ndescription: Every function a Lua mod can call, one page per fablex table, generated from the LuaLS stubs.\n---\n\n{GENERATED_NOTE}\n\n\
         Every function a Lua mod can call, generated from the same stubs your editor uses for autocomplete (`.fablex/types/fablex_api.lua` in a scaffolded mod). Every example on these pages runs in the mock game in CI.\n\n\
         **Stability (`0.1.0`):** Functions that don't depend on the game are **Stable from launch**. Functions that reach into the game are **Preview until verified in game**: they can still change until we have checked them in Fable, and the release notes list every change with its replacement. Functions marked **Experimental** do nothing in Fable yet, because the part that talks to the game isn't written. Don't build a mod for launch on them (see [Experimental features](/reference/experimental/)). `fablex.domains` is **Parked (`0.x-experimental`)**. See the [stability policy](/reference/stability/). To search every function at once, native plugin calls included, use the [API list](/reference/api/). From a terminal, `fablex api <name>` prints the same information.\n\n\
         | Page | Stability | Functions |\n| :--- | :--- | :--- |\n"
    );
    for spec in PAGES {
        let functions = page_functions(api, spec);
        let stability = crate::stability::namespace_stability(spec.prefix);
        let _ = writeln!(
            index,
            "| [{}](/reference/lua/{}/) | {} | {} |",
            spec.label,
            spec.file,
            stability.label(),
            functions.len()
        );
        let stability_banner = match stability {
            crate::stability::LuaApiStability::Stable => {
                "**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/))."
            }
            crate::stability::LuaApiStability::Preview => {
                "**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/))."
            }
            crate::stability::LuaApiStability::Experimental => {
                "**Stability:** Experimental.\n\n:::caution[Not in Fable yet]\nThese functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).\n:::"
            }
            crate::stability::LuaApiStability::Parked => {
                "**Stability:** Parked (`0.x-experimental`). It is `nil` on launch builds (see the [stability policy](/reference/stability/))."
            }
        };
        let mut md = format!(
            "---\ntitle: \"{}\"\ndescription: \"Lua API reference for {}.\"\n---\n\n{GENERATED_NOTE}\n\n{stability_banner}\n\n{}\n\n",
            spec.title, spec.title, spec.intro
        );
        if spec.file == "fablex" {
            md.push_str("## Lifecycle functions\n\nDefine any of these as globals in your script and FableExt calls them:\n\n| Function | When it runs |\n| :--- | :--- |\n");
            for cb in &api.callbacks {
                let _ = writeln!(md, "| `{}` | {} |", cb.name, cell(&cb.description));
            }
            md.push('\n');
            if let Some(example) = notes.get("lifecycle").and_then(|n| n.example.as_deref()) {
                let _ = writeln!(md, "```lua\n{}\n```\n", example.trim_end());
            }
        }
        for f in &functions {
            let experimental = stability != crate::stability::LuaApiStability::Experimental
                && f.stability == crate::stability::LuaApiStability::Experimental.as_str();
            write_function(&mut md, f, notes.get(&f.path), experimental);
        }
        let (classes, aliases) = page_types(api, &functions);
        if !classes.is_empty() || !aliases.is_empty() {
            md.push_str("## Types\n\n");
            for class in &classes {
                write_class(&mut md, class, api);
            }
            for alias in &aliases {
                write_alias(&mut md, api, alias);
            }
        }
        let markdown = format!("{}\n", md.trim_end());
        pages.push(ReferencePage {
            file: format!("{}.md", spec.file),
            slug: format!("reference/lua/{}", spec.file),
            label: spec.label.to_owned(),
            markdown,
            experimental: matches!(
                stability,
                crate::stability::LuaApiStability::Experimental
                    | crate::stability::LuaApiStability::Parked
            ),
        });
    }
    pages.insert(
        0,
        ReferencePage {
            file: "index.md".to_owned(),
            slug: "reference/lua".to_owned(),
            label: "Overview".to_owned(),
            markdown: format!("{}\n", index.trim_end()),
            experimental: false,
        },
    );
    pages
}

/// The sidebar group for the generated pages, as an ES module (`docs/src/lua-api-sidebar.mjs`).
#[must_use]
pub fn sidebar_module(pages: &[ReferencePage]) -> String {
    let mut out = String::from(
        "// Generated with the Lua API reference pages. Do not edit: run\n\
         // `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`.\n",
    );
    for (name, label, experimental) in [
        ("luaApiSidebar", "Lua API", false),
        ("luaApiExperimentalSidebar", "Lua functions", true),
    ] {
        let _ = writeln!(
            out,
            "export const {name} = {{\n  label: '{label}',\n  items: ["
        );
        for page in pages.iter().filter(|p| p.experimental == experimental) {
            let _ = writeln!(
                out,
                "    {{ label: '{}', slug: '{}' }},",
                page.label.replace('\'', "\\'"),
                page.slug
            );
        }
        out.push_str("  ],\n};\n");
    }
    out
}

/// Every key `notes` may use: function and method paths, plus `lifecycle`.
#[must_use]
pub fn note_keys() -> BTreeSet<String> {
    let api = lua_api();
    let mut keys: BTreeSet<String> = api.functions.iter().map(|f| f.path.clone()).collect();
    for class in &api.classes {
        keys.extend(class.methods.iter().map(|m| m.path.clone()));
    }
    keys.insert("lifecycle".to_owned());
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_lands_on_exactly_one_page() {
        let api = lua_api();
        let mut placed = BTreeSet::new();
        for spec in PAGES {
            for f in page_functions(&api, spec) {
                assert!(placed.insert(f.path.clone()), "{} on two pages", f.path);
            }
        }
        for f in &api.functions {
            assert!(placed.contains(&f.path), "{} on no page", f.path);
        }
    }

    #[test]
    fn signature_marks_optional_arguments() {
        let api = lua_api();
        let get = api
            .functions
            .iter()
            .find(|f| f.path == "fablex.config.get")
            .unwrap();
        assert_eq!(
            signature_line(get),
            "fablex.config.get(key, default?) -> FablexJsonValue"
        );
    }

    #[test]
    fn class_names_finds_nested_types() {
        assert_eq!(
            class_names("fun(ev: FablexPriceCalcEvent): FablexHookControl?"),
            vec!["FablexPriceCalcEvent", "FablexHookControl"]
        );
    }
}
