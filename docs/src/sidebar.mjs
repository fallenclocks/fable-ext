// The docs sidebar. Shared by astro.config.mjs and the llms.txt pages, so both list the
// same pages in the same order. Players first, then mod authors, then the internals.
import { luaApiSidebar } from './lua-api-sidebar.mjs';

export const sidebar = [
  {
    label: 'Getting Started (players)',
    items: [
      { label: 'What is FableExt?', slug: 'getting-started/what-is-fableext' },
      { label: 'Status', slug: 'status' },
      { label: 'Download & releases', slug: 'releases' },
      { label: 'Release channels', slug: 'getting-started/release-channels' },
      { label: 'Install FableExt', slug: 'getting-started/install-for-players' },
      { label: 'Coming from Skyrim or Cyberpunk?', slug: 'getting-started/coming-from-other-games' },
      { label: 'Troubleshooting', slug: 'getting-started/troubleshooting' },
      { label: 'Read a log', slug: 'getting-started/read-a-log' },
      { label: 'Player FAQ', slug: 'getting-started/faq' },
      { label: 'When Fable updates', slug: 'getting-started/game-updates' },
      { label: 'Verifying Downloads', slug: 'getting-started/verifying-downloads' },
      { label: 'Getting help', slug: 'getting-started/help' },
      { label: 'Installation (full reference)', slug: 'getting-started/installation' },
      { label: 'Vortex Diagnostics (post-launch)', slug: 'getting-started/vortex' },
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
    label: 'Make Mods',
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
      { label: 'Patches and replaced files (Tier 1)', slug: 'cookbook/tier1-patches-and-assets' },
      { label: 'Lua scripting (Tier 2)', slug: 'cookbook/tier2-lua-scripting' },
      { label: 'Native plugins in Rust and C++ (Tier 3)', slug: 'cookbook/tier3-native-plugins' },
      { label: 'Combine patches, Lua and Rust', slug: 'cookbook/combine-patches-lua-and-rust' },
      { label: 'Write a cheat mod', slug: 'cookbook/write-a-cheat-mod' },
      { label: 'Expose a framework API', slug: 'cookbook/expose-a-framework-api' },
      { label: 'Add a new item', slug: 'cookbook/add-a-new-item' },
      { label: 'Replace a body mesh (preview)', slug: 'cookbook/replace-a-body-mesh' },
      { label: 'Smooth body morphing', slug: 'cookbook/smooth-body-morphing' },
      { label: 'Permutation testing & repros', slug: 'cookbook/permutation-testing' },
      { label: 'RPG domain recipes (parked)', slug: 'cookbook/rpg-recipes' },
    ],
  },
  luaApiSidebar,
  {
    label: 'Reference',
    items: [
      {
        label: 'Mod files',
        items: [
          { label: 'JSON Schemas', slug: 'reference/schemas' },
          { label: 'New Items and Files', slug: 'reference/new-content' },
          { label: 'Settings Description (config.ui.toml)', slug: 'reference/settings-schema' },
          { label: 'Character Data (tags, rules, bodies)', slug: 'reference/character-data' },
          { label: 'Binary XML (.bxml) Format', slug: 'reference/bxml-format' },
          { label: 'Spatial Deltas (Draft)', slug: 'reference/spatial-deltas' },
          { label: 'Quest Graphs (Draft)', slug: 'reference/quest-graphs' },
        ],
      },
      {
        label: 'Tools',
        items: [
          { label: 'CLI Reference (fablex)', slug: 'reference/cli' },
          { label: 'FX Error Code Catalog', slug: 'reference/error-codes' },
          { label: 'For Mod Manager Authors', slug: 'reference/mod-managers' },
          { label: 'Mesh tools (fablex mesh)', slug: 'reference/mesh-tools' },
          { label: 'Blender add-on (preview)', slug: 'reference/blender-addon' },
        ],
      },
      {
        label: 'Native SDK & runtime',
        items: [
          { label: 'ABI, C/C++/Rust SDK & LuaLS API', slug: 'reference/abi-sdk-lua' },
          { label: 'Shared Contracts & Actuators', slug: 'reference/contracts' },
          { label: 'Address Library & Hooks', slug: 'reference/address-library' },
          { label: 'Actor control leases', slug: 'reference/leases' },
          { label: 'Runtime Boot & Config', slug: 'reference/runtime-config' },
          { label: 'RPG Domains (0.x-experimental)', slug: 'reference/rpg-domains' },
        ],
      },
      {
        label: 'In-game UI',
        items: [
          { label: 'Mod Settings Menu', slug: 'reference/settings-menu' },
          { label: 'In-game Console', slug: 'reference/console' },
          { label: 'Overlay Windows', slug: 'reference/overlay-windows' },
          { label: 'Game Object Explorer', slug: 'reference/explorer' },
        ],
      },
      {
        label: 'Policies',
        items: [
          { label: 'Performance budget', slug: 'reference/performance-budget' },
          { label: 'Stability & Deprecation Policy', slug: 'reference/stability' },
          { label: 'Licensing', slug: 'reference/licensing' },
          { label: 'Code Signing Policy', slug: 'reference/code-signing-policy' },
        ],
      },
    ],
  },
  {
    // Maintainers' launch and patch checklists. Not needed to make a mod.
    label: 'Launch Runbooks',
    collapsed: true,
    items: [
      { label: 'Fable Day-One Checklist', slug: 'architecture/fable-day-one' },
      { label: 'Day-1 Recon Triage Playbook', slug: 'architecture/day1-recon-playbook' },
      { label: 'Release-Day Runbook', slug: 'architecture/release-day-runbook' },
      { label: 'Patch-Day Runbook', slug: 'architecture/patch-day-runbook' },
      { label: 'In-Game Self-Test', slug: 'architecture/in-game-self-test' },
      { label: 'Gameplay Tests', slug: 'architecture/gameplay-tests' },
    ],
  },
  {
    // How FableExt works inside. Not needed to make a mod, so it starts collapsed.
    label: 'Internals',
    collapsed: true,
    items: [
      { label: 'Workspace Crate DAG', slug: 'architecture/workspace-dag' },
      { label: 'USVFS & DirectStorage Layering', slug: 'architecture/vfs-and-directstorage' },
      { label: 'Runtime Asset Serving', slug: 'architecture/runtime-asset-serving' },
      { label: 'Character Extension Points', slug: 'architecture/character-extension-points' },
      { label: 'glTF Conventions for Meshes (preview)', slug: 'architecture/gltf-conventions' },
      { label: 'What FableExt Protects Against', slug: 'architecture/threat-model' },
      { label: 'Fault Isolation & SEH Crash Bundles', slug: 'architecture/fault-isolation-and-seh' },
      { label: 'Pause Menu Integration (plan)', slug: 'architecture/pause-menu-integration' },
    ],
  },
];
