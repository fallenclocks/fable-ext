// The docs sidebar. Shared by astro.config.mjs and the llms.txt pages, so both list the
// same pages in the same order. Players first, then mod authors, then the internals.
import { luaApiExperimentalSidebar, luaApiSidebar } from './lua-api-sidebar.mjs';

export const sidebar = [
  {
    label: 'Getting started (players)',
    items: [
      { label: 'What is FableExt?', slug: 'getting-started/what-is-fableext' },
      { label: 'Can you mod Fable?', slug: 'getting-started/can-you-mod-fable' },
      { label: 'Status', slug: 'status' },
      { label: 'Download & releases', slug: 'releases' },
      { label: 'Release channels', slug: 'getting-started/release-channels' },
      { label: 'Install FableExt', slug: 'getting-started/install-for-players' },
      { label: 'Coming from Skyrim or Cyberpunk?', slug: 'getting-started/coming-from-other-games' },
      { label: 'Troubleshooting', slug: 'getting-started/troubleshooting' },
      { label: 'Read a log', slug: 'getting-started/read-a-log' },
      { label: 'Player FAQ', slug: 'getting-started/faq' },
      { label: 'When Fable updates', slug: 'getting-started/game-updates' },
      { label: 'Verifying downloads', slug: 'getting-started/verifying-downloads' },
      { label: 'Getting help', slug: 'getting-started/help' },
      { label: 'Installation (full reference)', slug: 'getting-started/installation' },
      { label: 'Vortex diagnostics (post-launch)', slug: 'getting-started/vortex' },
    ],
  },
  {
    label: 'Fable Mod Manager',
    items: [
      { label: 'Overview', slug: 'mod-manager' },
      { label: 'Set up and add mods', slug: 'mod-manager/setup' },
      { label: 'Save and share loadouts', slug: 'mod-manager/loadouts' },
      { label: 'Fix a problem', slug: 'mod-manager/fix-a-problem' },
    ],
  },
  {
    label: 'Make mods',
    items: [
      { label: 'Start here', slug: 'tutorials' },
      { label: 'Your first data mod', slug: 'tutorials/first-data-mod' },
      { label: 'Your first texture swap', slug: 'tutorials/first-texture-swap' },
      { label: 'Your first Lua mod', slug: 'tutorials/first-lua-mod' },
      { label: 'Your first Rust mod', slug: 'tutorials/first-rust-mod' },
      { label: 'Your first C++ mod', slug: 'tutorials/first-cpp-mod' },
      { label: 'Example gallery', slug: 'examples/gallery' },
      { label: 'Make a new mod with fablex new', slug: 'getting-started/scaffolding' },
      { label: 'Using AI coding assistants', slug: 'getting-started/ai-assistants' },
      { label: 'Publish on Nexus', slug: 'getting-started/mo2-and-nexus' },
    ],
  },
  {
    label: 'Cookbook',
    items: [
      { label: 'Write a cheat mod', slug: 'cookbook/write-a-cheat-mod' },
      { label: 'Replace a body mesh (preview)', slug: 'cookbook/replace-a-body-mesh' },
      { label: 'Patches and replaced files (Tier 1)', slug: 'cookbook/tier1-patches-and-assets' },
      { label: 'Lua scripting (Tier 2)', slug: 'cookbook/tier2-lua-scripting' },
      { label: 'Native plugins in Rust and C++ (Tier 3)', slug: 'cookbook/tier3-native-plugins' },
      { label: 'Combine patches, Lua and Rust', slug: 'cookbook/combine-patches-lua-and-rust' },
      { label: 'Expose a framework API', slug: 'cookbook/expose-a-framework-api' },
      { label: 'Permutation testing & repros', slug: 'cookbook/permutation-testing' },
    ],
  },
  luaApiSidebar,
  {
    label: 'Reference',
    items: [
      { label: 'API list (all functions)', slug: 'reference/api' },
      {
        label: 'Mod files',
        items: [
          { label: 'JSON schemas', slug: 'reference/schemas' },
          { label: 'Settings description (config.ui.toml)', slug: 'reference/settings-schema' },
          { label: 'Binary XML (.bxml) format', slug: 'reference/bxml-format' },
        ],
      },
      {
        label: 'Tools',
        items: [
          { label: 'CLI reference (fablex)', slug: 'reference/cli' },
          { label: 'Error code catalog (FX-E*)', slug: 'reference/error-codes' },
          { label: 'For mod manager authors', slug: 'reference/mod-managers' },
          { label: 'Mesh tools (fablex mesh)', slug: 'reference/mesh-tools' },
          { label: 'Blender add-on (preview)', slug: 'reference/blender-addon' },
        ],
      },
      {
        label: 'Native SDK & runtime',
        items: [
          { label: 'ABI, C/C++/Rust SDK & LuaLS API', slug: 'reference/abi-sdk-lua' },
          { label: 'Shared contracts & actuators', slug: 'reference/contracts' },
          { label: 'Address library & hooks', slug: 'reference/address-library' },
          { label: 'Actor control leases', slug: 'reference/leases' },
          { label: 'Runtime boot & config', slug: 'reference/runtime-config' },
        ],
      },
      {
        label: 'In-game UI',
        items: [
          { label: 'Mod settings menu', slug: 'reference/settings-menu' },
          { label: 'In-game console', slug: 'reference/console' },
          { label: 'Overlay windows', slug: 'reference/overlay-windows' },
          { label: 'Game object explorer', slug: 'reference/explorer' },
        ],
      },
      {
        label: 'Policies',
        items: [
          { label: 'Performance budget', slug: 'reference/performance-budget' },
          { label: 'Stability & deprecation policy', slug: 'reference/stability' },
          { label: 'Licensing', slug: 'reference/licensing' },
          { label: 'Code signing policy', slug: 'reference/code-signing-policy' },
        ],
      },
    ],
  },
  {
    // Features with no game side yet. They run in the mock game and do nothing in Fable, so they
    // stay out of the sections above. Move a page back when its feature works in the game.
    label: 'Experimental (not in Fable yet)',
    collapsed: true,
    items: [
      { label: 'What is experimental?', slug: 'reference/experimental' },
      { label: 'Add a new item', slug: 'cookbook/add-a-new-item' },
      { label: 'New items and files', slug: 'reference/new-content' },
      { label: 'Smooth body morphing', slug: 'cookbook/smooth-body-morphing' },
      { label: 'Character data (tags, rules, bodies)', slug: 'reference/character-data' },
      { label: 'Quest graphs (draft)', slug: 'reference/quest-graphs' },
      { label: 'Spatial deltas (draft)', slug: 'reference/spatial-deltas' },
      { label: 'RPG domains (parked)', slug: 'reference/rpg-domains' },
      { label: 'RPG domain recipes (parked)', slug: 'cookbook/rpg-recipes' },
      luaApiExperimentalSidebar,
    ],
  },
  {
    // Maintainers' launch and patch checklists. Not needed to make a mod.
    label: 'Launch runbooks',
    collapsed: true,
    items: [
      { label: 'Fable day-one checklist', slug: 'architecture/fable-day-one' },
      { label: 'Day-1 recon triage playbook', slug: 'architecture/day1-recon-playbook' },
      { label: 'Release-day runbook', slug: 'architecture/release-day-runbook' },
      { label: 'Patch-day runbook', slug: 'architecture/patch-day-runbook' },
      { label: 'In-game self-test', slug: 'architecture/in-game-self-test' },
      { label: 'Gameplay tests', slug: 'architecture/gameplay-tests' },
    ],
  },
  {
    // How FableExt works inside. Not needed to make a mod, so it starts collapsed.
    label: 'Internals',
    collapsed: true,
    items: [
      { label: 'Workspace crate DAG', slug: 'architecture/workspace-dag' },
      { label: 'USVFS & DirectStorage layering', slug: 'architecture/vfs-and-directstorage' },
      { label: 'Runtime asset serving', slug: 'architecture/runtime-asset-serving' },
      { label: 'Character extension points', slug: 'architecture/character-extension-points' },
      { label: 'glTF conventions for meshes (preview)', slug: 'architecture/gltf-conventions' },
      { label: 'What FableExt protects against', slug: 'architecture/threat-model' },
      { label: 'Fault isolation & SEH crash bundles', slug: 'architecture/fault-isolation-and-seh' },
      { label: 'Pause menu integration (plan)', slug: 'architecture/pause-menu-integration' },
    ],
  },
];
