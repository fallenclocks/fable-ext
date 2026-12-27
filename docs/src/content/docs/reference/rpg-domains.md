---
title: RPG domains (0.x-experimental)
description: Reference for FableExt's six gameplay domains, which are parked until the game is mapped.
---

FableExt has six gameplay domains. Mods reach them through `FablexHostApi::query_domain` in C and Rust, `FableRpgBridge` in `fablex-bridge-api`, and `fablex.domains.*` in Lua.

> **Parked for launch.** The six RPG domains below are not part of the launch. Until each one is implemented and checked against the released game, the in-game host answers every `query_domain` call with `NULL` (and `fablex.domains.*` returns `nil`), except for the overlay `ui` registry. The Rust SDK wrappers need the `experimental-domains` feature of `fablex-sdk`, and the `MockEngineBridge` that simulates the domains is only built with the `mock` feature of `fablex-bridge-api` (tests and the CLI). The C ABI as a whole is `0.x` until the day-one runbook is done and the first game patch has been handled (expected about a month after launch), so breaking changes are still allowed. Starting up, the virtual file system, patches, Lua and co-saves do not depend on any domain.
>
> Write mods so they work when a domain is missing: check for `nil` / `None` instead of listing the domain in `required_domains`, which fails with `FX-E109` on today's builds.

Mods list the domains they can't work without under `"required_domains"` in `manifest.json`. If such a domain is missing or its signatures no longer match (`FX-E302`), the mod gets `FX-E109`. A domain you did not list returns `None` / `nil` instead.

## 1. `character` (`FABLEX_DOMAIN_CHARACTER = 1`, `FablexCharacterV0`)

- Replaces `.modelbin` meshes and skeletons per slot (`Head`, `Torso`, `Hands`, `Legs`, `Hair`, `Weapon`).
- Changes `Mrph` morph target weights while the game runs (body build, facial sliders, age, morality).
- Registers wardrobe items, materials and skins under your mod's name (`mod_id:outfit_slug`).

## 2. `ui` (`FABLEX_DOMAIN_UI = 2`, `FablexUiV0`)

- A DX12 ImGui overlay (`FableUiBridge`) for SDR, HDR10 and scRGB.
- Replacement files for the game's menus and HUD, and `OnMenuOpened` / `OnMenuClosed` callbacks.
- Keeps `WndProc`, RawInput, `XInput` and `GameInput` input from the game while an overlay window uses it.

## 3. `economy` (`FABLEX_DOMAIN_ECONOMY = 3`, `FablexEconomyV0`)

- Adds items to a vendor's stock (`OnShopInventoryPopulate`).
- Changes prices and reputation effects (`OnCalculateItemPrice`).
- Hooks for property rent, wages, and job and minigame rewards.

## 4. `npc_social` (`FABLEX_DOMAIN_NPC_SOCIAL = 4`, `FablexNpcSocialV0`)

- Flags that a villager remembers, stored in the co-save where needed.
- Reads and hooks daily routines and jobs.
- Reputation per settlement, faction standings, and hooks for romance, family and companions.

## 5. `combat` (`FABLEX_DOMAIN_COMBAT = 5`, `FablexCombatV0`)

- Hooks for melee, ranged and Will spell damage and upgrades.
- Combo and finisher triggers.
- Changes to weapon attributes, encounters and spawn tables.

## 6. `world` (`FABLEX_DOMAIN_WORLD = 6`, `FablexWorldV0`)

- Quest stage flags and new dialogue (`OnQuestStageChanged`).
- Hooks for Demon Door unlocks, region streaming and fast travel, changes to time of day and weather, and replacement audio files.
