//! Tier 3 native FableExt starter plugin (`hero-morph-unlocker`).
//!
//! Demonstrates `FablexPlugin`, `export_fablex_plugin!`, capability-gated
//! `0.x-experimental` Character domain access, and cross-platform unit testing
//! against `fablex_bridge_api::MockEngineBridge`.

use fablex_sdk::{
    export_fablex_plugin, FablexCharacterSlot, FablexEntityHandle, FablexLogLevel, FablexPlugin,
    HostApi, SdkError,
};
use serde::{Deserialize, Serialize};

const MOD_ID: &str = "hero-morph-unlocker";
const PLAYER_ENTITY: FablexEntityHandle = FablexEntityHandle(1);
const DEFAULT_CLOAK_MODEL: &str = "Media/Characters/Hero/Wardrobe/guild_cloak.modelbin";
const DEFAULT_CLOAK_MATERIAL: &str = "Media/Characters/Hero/Materials/guild_cloak.materialbin";

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct MorphSettings {
    strength_weight: f32,
    will_lines_weight: f32,
    hero_cloak_vpath: String,
    hero_cloak_material_vpath: String,
}

impl Default for MorphSettings {
    fn default() -> Self {
        Self {
            strength_weight: 0.65,
            will_lines_weight: 0.40,
            hero_cloak_vpath: DEFAULT_CLOAK_MODEL.to_owned(),
            hero_cloak_material_vpath: DEFAULT_CLOAK_MATERIAL.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct HeroMorphConfig {
    morphs: MorphSettings,
}

#[derive(Debug, Serialize)]
struct MorphUnlockedEvent<'a> {
    mod_id: &'a str,
    character_domain_active: bool,
    strength_weight: f32,
    will_lines_weight: f32,
}

/// Native Tier 3 plugin unlocking Hero morph presets and registering a custom Guild Cloak wardrobe item.
#[derive(Debug, Default)]
pub struct HeroMorphUnlockerPlugin {
    character_domain_active: bool,
    settings: MorphSettings,
}

impl FablexPlugin for HeroMorphUnlockerPlugin {
    fn mod_id(&self) -> &str {
        MOD_ID
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        let cfg = host.config::<HeroMorphConfig>().unwrap_or_default();
        self.settings = cfg.morphs;

        host.log(
            FablexLogLevel::Info,
            "Hero Morph Unlocker registered; querying 0.x-experimental Character domain",
        )?;

        if let Some(character) = host.domains().character() {
            self.character_domain_active = true;

            character.set_morph_weight(
                PLAYER_ENTITY,
                "hero_strength",
                self.settings.strength_weight,
            )?;
            character.set_morph_weight(
                PLAYER_ENTITY,
                "hero_will_lines",
                self.settings.will_lines_weight,
            )?;
            character.register_wardrobe_item(
                "hero-morph-unlocker:guild_cloak",
                &self.settings.hero_cloak_vpath,
                &self.settings.hero_cloak_material_vpath,
            )?;
            character.set_slot_mesh_override(
                FablexCharacterSlot::Torso,
                &self.settings.hero_cloak_vpath,
            )?;
        } else {
            self.character_domain_active = false;
            host.log(
                FablexLogLevel::Warn,
                "Character domain unavailable on this game build; morph presets skipped",
            )?;
        }

        host.emit_event(
            "hero_morph:registered",
            &MorphUnlockedEvent {
                mod_id: MOD_ID,
                character_domain_active: self.character_domain_active,
                strength_weight: self.settings.strength_weight,
                will_lines_weight: self.settings.will_lines_weight,
            },
        )?;

        Ok(())
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        Ok(())
    }

    fn on_unload(&mut self) -> Result<(), SdkError> {
        self.character_domain_active = false;
        Ok(())
    }
}

export_fablex_plugin!(HeroMorphUnlockerPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{
        CharacterSlot, DomainId, EngineBridge, EntityHandle, GameBuildInfo, MockEngineBridge,
        VPath, WardrobeItem,
    };

    #[test]
    fn plugin_mod_id_matches_manifest() {
        let plugin = HeroMorphUnlockerPlugin::default();
        assert_eq!(plugin.mod_id(), "hero-morph-unlocker");
    }

    #[test]
    fn mock_bridge_character_morphs_slots_and_wardrobe_roundtrip() {
        let bridge = MockEngineBridge::new()
            .with_build_info(GameBuildInfo {
                steam_app_id: 2639500,
                steam_build_id: 15849201,
                exe_version: "1.0.0".to_owned(),
                exe_sha256: None,
            })
            .with_all_mock_domains();

        let rpg = bridge
            .query_rpg_domain()
            .expect("RPG bridge should be available on mock");
        let character = rpg
            .character()
            .expect("Character domain should be enabled on mock");

        // Initial morph weights default to 0.0
        assert_eq!(
            character
                .get_morph_weight(EntityHandle::PLAYER, "hero_strength")
                .expect("read initial strength morph"),
            0.0
        );

        // Apply Hero morph weights
        character
            .set_morph_weight(EntityHandle::PLAYER, "hero_strength", 0.65)
            .expect("set strength morph");
        character
            .set_morph_weight(EntityHandle::PLAYER, "hero_will_lines", 0.40)
            .expect("set will lines morph");

        assert!(
            (character
                .get_morph_weight(EntityHandle::PLAYER, "hero_strength")
                .expect("read updated strength morph")
                - 0.65)
                .abs()
                < 1e-6
        );
        assert!(
            (character
                .get_morph_weight(EntityHandle::PLAYER, "hero_will_lines")
                .expect("read updated will morph")
                - 0.40)
                .abs()
                < 1e-6
        );

        // Mount and verify Torso slot mesh override + custom wardrobe registration
        let cloak_model = VPath::new(DEFAULT_CLOAK_MODEL).expect("valid model vpath");
        let cloak_material = VPath::new(DEFAULT_CLOAK_MATERIAL).expect("valid material vpath");

        character
            .register_wardrobe_item(WardrobeItem {
                namespaced_id: "hero-morph-unlocker:guild_cloak".to_owned(),
                slot: CharacterSlot::Torso,
                model_vpath: cloak_model.clone(),
                material_vpath: Some(cloak_material),
            })
            .expect("register wardrobe item");

        character
            .set_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso, &cloak_model)
            .expect("set torso slot override");

        assert_eq!(
            character
                .get_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso)
                .expect("get torso slot override"),
            Some(cloak_model)
        );
        assert_eq!(
            character
                .list_wardrobe_items()
                .expect("list wardrobe items")
                .len(),
            1
        );
    }

    #[test]
    fn character_domain_degrades_gracefully_when_unavailable() {
        let bridge = MockEngineBridge::new().with_domain_enabled(DomainId::Character, false);
        let rpg = bridge.query_rpg_domain().expect("RPG bridge present");
        assert!(
            rpg.character().is_none(),
            "disabled Character domain must fail closed to None"
        );
    }
}
