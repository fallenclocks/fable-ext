---
title: RPG Domains (0.x-experimental)
description: Reference for FableExt's six capability-gated gameplay domains exposed via query_domain and FableRpgBridge.
---

FableExt exposes six gameplay domains behind versioned capability queries (`FablexHostApi::query_domain` in C/Rust, `FableRpgBridge` in `fablex-bridge-api`, and `fablex.domains.*` in Lua 5.4).

> **Pre-Launch Stability Policy:** Core lifecycle, VFS, patch engine, Lua runtime, and co-save contracts freeze at `v1.0` in Phase 0. All six RPG domains below remain explicitly **`0.x-experimental`** (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`) until verified against Fable's live Steam binary, promoting individually to `v1` as adapters stabilize.

Mods declare required domains under `"required_domains"` in `manifest.json`; missing or signature-degraded domains (`FX-E302`) emit `FX-E109` for hard requirements or return `None` / `nil` for graceful degradation.

## 1. `character` (`FABLEX_DOMAIN_CHARACTER = 1`, `FablexCharacterV0`)

- Slot-based `.modelbin` mesh and skeleton overrides (`Head`, `Torso`, `Hands`, `Legs`, `Hair`, `Weapon`).
- Runtime `Mrph` morph target weight adjustments (body build, facial sliders, age, morality).
- Namespaced wardrobe, material, and skin registration (`mod_id:outfit_slug`).

## 2. `ui` (`FABLEX_DOMAIN_UI = 2`, `FablexUiV0`)

- Self-contained DX12 ImGui overlay canvas (`FableUiBridge`) with SDR, HDR10, and scRGB support.
- Native menu/HUD virtual asset override coordination and `OnMenuOpened` / `OnMenuClosed` lifecycle callbacks.
- Automatic `WndProc`, RawInput, `XInput`, and `GameInput` focus gating when overlay windows capture input.

## 3. `economy` (`FABLEX_DOMAIN_ECONOMY = 3`, `FablexEconomyV0`)

- Vendor stock injection (`OnShopInventoryPopulate`).
- Dynamic price and reputation modifiers (`OnCalculateItemPrice`).
- Property/landlord rent, wage, and job/minigame reward hooks.

## 4. `npc_social` (`FABLEX_DOMAIN_NPC_SOCIAL = 4`, `FablexNpcSocialV0`)

- Persistent villager memory flags backed by `<save_slot>.fablex` co-save state where needed.
- Daily routine and employment state inspection/hooks.
- Per-settlement reputation traits, faction standings, and romance/family/companion hooks.

## 5. `combat` (`FABLEX_DOMAIN_COMBAT = 5`, `FablexCombatV0`)

- Melee, ranged, and Will spell damage and upgrade hooks.
- Combo and finisher triggers.
- Weapon attribute overrides and encounter/spawn table tuning.

## 6. `world` (`FABLEX_DOMAIN_WORLD = 6`, `FablexWorldV0`)

- Quest stage flags and dialogue registration (`OnQuestStageChanged`).
- Demon Door unlock hooks, region streaming/fast-travel triggers, time-of-day/weather overrides, and audio virtual overrides.
