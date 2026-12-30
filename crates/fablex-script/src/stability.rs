//! Single source of truth for per-namespace Lua API stability (`#284`).
//!
//! Feeds both the generated LuaLS stubs (`sdk-types/fablex_api.lua`), the machine-readable
//! API manifest (`sdk-types/fablex_api.json`), and the generated Lua reference pages
//! (`docs/src/content/docs/reference/lua/*.md`).

use std::collections::BTreeMap;

/// Stability guarantee for a Lua API namespace or function at launch (`0.1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LuaApiStability {
    /// Game-independent surface: keeps its shape from `0.1.0` on; changes follow the deprecation policy.
    Stable,
    /// Game-facing surface designed against the mock game: shape may adjust until verified in Fable.
    Preview,
    /// The game side is not written yet, so it does nothing in Fable. An ID table alone can't turn
    /// it on: it needs a new FableExt release. The shape may change.
    Experimental,
    /// Parked `0.x-experimental` RPG domain surface (returns `nil` on launch builds).
    Parked,
}

impl LuaApiStability {
    /// Machine-readable string stored in `fablex_api.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "preview",
            Self::Experimental => "experimental",
            Self::Parked => "parked",
        }
    }

    /// Plain-English label shown in the generated Lua reference pages and index table.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable from launch",
            Self::Preview => "Preview until verified in game",
            Self::Experimental => "Experimental: not in Fable yet",
            Self::Parked => "Parked (`0.x-experimental`)",
        }
    }

    /// LuaLS doc-comment line inserted on non-stable functions in `sdk-types/fablex_api.lua`.
    #[must_use]
    pub const fn stub_note(self) -> Option<&'static str> {
        match self {
            Self::Stable => None,
            Self::Preview => {
                Some("--- Stability: Preview until verified in game (see stability policy).")
            }
            Self::Experimental => {
                Some("--- Stability: Experimental, not in Fable yet (see stability policy).")
            }
            Self::Parked => {
                Some("--- Stability: Parked (0.x-experimental; returns nil on launch builds).")
            }
        }
    }
}

/// Returns the stability level for a Lua function path (`fablex.*`), page prefix, or class method
/// (`ClassName:method`).
///
/// This table is the single source of truth for `#284`:
/// - Game-independent namespaces are [`LuaApiStability::Stable`].
/// - Game-facing namespaces are [`LuaApiStability::Preview`] until verified in Fable.
/// - Namespaces and functions with no game side in this release are
///   [`LuaApiStability::Experimental`].
/// - `fablex.domains.*` is [`LuaApiStability::Parked`].
#[must_use]
pub fn namespace_stability(path: &str) -> LuaApiStability {
    if let Some((class_name, _)) = path.split_once(':') {
        return match class_name {
            "FablexPipeline" | "FablexPipelineHandle" | "FablexActorCoSave" => {
                LuaApiStability::Stable
            }
            _ => LuaApiStability::Preview,
        };
    }

    if path.starts_with("fablex.domains") {
        return LuaApiStability::Parked;
    }

    // `ForzaTechBridge` has no actor, body, morph or new-item support, and these actuators are not
    // among `gameplay_actuators`. Move an entry to the preview list when its game side is written.
    const EXPERIMENTAL_PREFIXES: &[&str] = &[
        "fablex.actors",
        "fablex.tags",
        "fablex.bodies",
        "fablex.morphs",
        "fablex.content",
        "fablex.act.set_npc_attitude",
        "fablex.act.play_stock_emote",
        "fablex.act.register_interact_prompt",
    ];

    const PREVIEW_PREFIXES: &[&str] = &[
        "fablex.player",
        "fablex.inventory",
        "fablex.stats",
        "fablex.residents",
        "fablex.settlements",
        "fablex.world",
        "fablex.leases",
        "fablex.addr",
        "fablex.act",
        "fablex.ui",
        "fablex.input",
    ];

    let under = |prefixes: &[&str]| {
        prefixes.iter().any(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    if under(EXPERIMENTAL_PREFIXES) {
        return LuaApiStability::Experimental;
    }
    if under(PREVIEW_PREFIXES) {
        return LuaApiStability::Preview;
    }

    LuaApiStability::Stable
}

/// Annotates preview and parked functions in generated LuaLS stubs (`sdk-types/fablex_api.lua`)
/// using [`namespace_stability`], keeping editor autocomplete and reference pages in exact sync.
#[must_use]
pub fn mark_stubs_with_stability(stubs: &str) -> String {
    let mut class_to_path: BTreeMap<String, String> = BTreeMap::new();
    class_to_path.insert("fablex".to_owned(), "fablex".to_owned());
    for line in stubs.lines() {
        if let Some(rest) = line.strip_prefix("fablex.") {
            if let Some((field, rhs)) = rest.split_once(" = ") {
                let class = rhs.trim();
                if class.starts_with("Fablex") {
                    class_to_path.insert(class.to_owned(), format!("fablex.{field}"));
                }
            }
        }
    }
    // Also detect domain subtables like `---@field character? FablexCharacterDomain`.
    for line in stubs.lines() {
        if let Some(rest) = line.strip_prefix("---@field ") {
            let mut parts = rest.split_whitespace();
            if let (Some(field), Some(ty)) = (parts.next(), parts.next()) {
                if ty.ends_with("Domain") {
                    let clean_field = field.trim_end_matches('?');
                    let clean_ty = ty.trim_end_matches('?');
                    class_to_path
                        .insert(clean_ty.to_owned(), format!("fablex.domains.{clean_field}"));
                }
            }
        }
    }

    let lines: Vec<&str> = stubs.split('\n').collect();
    let mut out = String::with_capacity(stubs.len() + 2048);
    let mut pending: Vec<String> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        if !line.starts_with("---") {
            if let Some(rest) = line.strip_prefix("function ") {
                if let Some((qualified, _)) = rest.split_once('(') {
                    let stability = if qualified.contains(':') {
                        namespace_stability(qualified)
                    } else if let Some((class, func)) = qualified.rsplit_once('.') {
                        let base = class_to_path
                            .get(class)
                            .map(String::as_str)
                            .unwrap_or(class);
                        namespace_stability(&format!("{base}.{func}"))
                    } else {
                        namespace_stability(qualified)
                    };
                    if let Some(note) = stability.stub_note() {
                        if !pending.iter().any(|l| l == note) {
                            let tag_at = pending
                                .iter()
                                .position(|l| l.starts_with("---@"))
                                .unwrap_or(pending.len());
                            pending.insert(tag_at, note.to_owned());
                        }
                    }
                }
            }
            for p in pending.drain(..) {
                out.push_str(&p);
                out.push('\n');
            }
            out.push_str(line);
            if idx + 1 < lines.len() {
                out.push('\n');
            }
        } else {
            pending.push((*line).to_owned());
        }
    }
    for p in pending {
        out.push_str(&p);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stability_table_separates_game_independent_and_game_facing_namespaces() {
        for stable in [
            "fablex.after",
            "fablex.log.info",
            "fablex.config.get",
            "fablex.events.emit",
            "fablex.cosave.get",
            "fablex.interop.call",
            "fablex.mod.active_mods",
            "fablex.pipeline.add",
            "fablex.contracts.ask",
        ] {
            assert_eq!(
                namespace_stability(stable),
                LuaApiStability::Stable,
                "{stable}"
            );
        }
        for preview in [
            "fablex.player.get_health",
            "fablex.inventory.give",
            "fablex.stats.get",
            "fablex.world.get_time",
            "fablex.leases.acquire",
            "fablex.act.adjust_gold",
            "fablex.addr.hook",
            "fablex.act.apply",
            "fablex.ui.create_window",
            "FablexUiWindow:set_visible",
            "FablexActor:get",
        ] {
            assert_eq!(
                namespace_stability(preview),
                LuaApiStability::Preview,
                "{preview}"
            );
        }
        for experimental in [
            "fablex.actors.player",
            "fablex.tags.has",
            "fablex.bodies.assign",
            "fablex.morphs.set",
            "fablex.content.get",
            "fablex.act.set_npc_attitude",
            "fablex.act.play_stock_emote",
            "fablex.act.register_interact_prompt",
        ] {
            assert_eq!(
                namespace_stability(experimental),
                LuaApiStability::Experimental,
                "{experimental}"
            );
        }
        assert_eq!(
            namespace_stability("fablex.domains.character.set_morph"),
            LuaApiStability::Parked
        );
    }
}
