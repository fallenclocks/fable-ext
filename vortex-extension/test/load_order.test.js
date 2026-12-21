'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const loadOrder = require('../lib/load_order');

function writeJson(filePath, obj) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(obj, null, 2)}\n`, 'utf8');
}

test('computeLoadOrder and syncLoadOrder emit schema-valid fablex_load_order.json respecting Vortex rules, priorities, disabled mods, and manual mods', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'fablex-vortex-lo-'));
  try {
    const staging = path.join(tmp, 'staging');
    const gameRoot = path.join(tmp, 'game');
    const modsDir = path.join(gameRoot, 'FableExtMods');
    fs.mkdirSync(modsDir, { recursive: true });

    // Create staged mods
    writeJson(path.join(staging, 'v-core', 'FableExtMods', 'core_lib', 'manifest.json'), {
      schema_version: 1,
      mod_id: 'core_lib',
      name: 'Core Lib',
      version: '1.0.0',
    });
    writeJson(path.join(staging, 'v-alpha', 'FableExtMods', 'alpha_mod', 'manifest.json'), {
      schema_version: 1,
      mod_id: 'alpha_mod',
      name: 'Alpha',
      version: '1.0.0',
    });
    writeJson(path.join(staging, 'v-beta', 'FableExtMods', 'beta_mod', 'manifest.json'), {
      schema_version: 1,
      mod_id: 'beta_mod',
      name: 'Beta',
      version: '1.0.0',
    });
    writeJson(path.join(staging, 'v-disabled', 'FableExtMods', 'disabled_mod', 'manifest.json'), {
      schema_version: 1,
      mod_id: 'disabled_mod',
      name: 'Disabled',
      version: '1.0.0',
    });
    // Framework runtime zip staged without any mod manifest must be ignored.
    fs.mkdirSync(path.join(staging, 'v-framework', 'FableExtMods', '_bin'), { recursive: true });
    fs.writeFileSync(path.join(staging, 'v-framework', 'version.dll'), 'pe');

    // Manual unmanaged mod deployed directly in FableExtMods/
    writeJson(path.join(modsDir, 'manual_tweak', 'manifest.json'), {
      schema_version: 1,
      mod_id: 'manual_tweak',
      name: 'Manual',
      version: '1.0.0',
    });

    const mods = {
      'v-core': {
        id: 'v-core',
        installationPath: 'v-core',
        attributes: { loadOrder: 20, logicalFileName: 'CoreLib' },
        rules: [],
      },
      'v-alpha': {
        id: 'v-alpha',
        installationPath: 'v-alpha',
        attributes: { loadOrder: 1, logicalFileName: 'AlphaMod' },
        // Explicit Vortex rule: alpha loads AFTER core_lib (even though priority 1 < 20)
        rules: [{ type: 'after', reference: { id: 'v-core' } }],
      },
      'v-beta': {
        id: 'v-beta',
        installationPath: 'v-beta',
        attributes: { loadOrder: 5, logicalFileName: 'BetaMod' },
        // Explicit Vortex rule: beta loads BEFORE core_lib via logicalFileName
        rules: [{ type: 'before', reference: { logicalFileName: 'CoreLib' } }],
      },
      'v-disabled': {
        id: 'v-disabled',
        installationPath: 'v-disabled',
        attributes: { loadOrder: 0 },
        rules: [],
      },
      'v-framework': {
        id: 'v-framework',
        installationPath: 'v-framework',
        attributes: { loadOrder: 0 },
        rules: [],
      },
    };
    const modState = {
      'v-core': { enabled: true },
      'v-alpha': { enabled: true },
      'v-beta': { enabled: true },
      'v-disabled': { enabled: false },
      'v-framework': { enabled: true },
    };

    const res1 = loadOrder.syncLoadOrder({
      mods,
      modState,
      stagingPath: staging,
      modsDir,
      gameRoot,
      profile: 'Default',
    });
    assert.strictEqual(res1.written, true);
    assert.deepStrictEqual(res1.order, ['beta_mod', 'core_lib', 'alpha_mod', 'manual_tweak']);

    const saved = JSON.parse(fs.readFileSync(path.join(modsDir, 'fablex_load_order.json'), 'utf8'));
    assert.strictEqual(saved.schema_version, 1);
    assert.strictEqual(saved.generated_by, 'vortex');
    assert.match(saved.generated_at, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
    assert.strictEqual(saved.profile, 'Default');
    assert.strictEqual(saved.game_root, gameRoot);
    assert.deepStrictEqual(
      saved.mods.map((m) => ({ mod_id: m.mod_id, enabled: m.enabled, priority: m.priority })),
      [
        { mod_id: 'beta_mod', enabled: true, priority: 0 },
        { mod_id: 'core_lib', enabled: true, priority: 1 },
        { mod_id: 'alpha_mod', enabled: true, priority: 2 },
        { mod_id: 'manual_tweak', enabled: true, priority: 3 },
      ],
    );

    // Second sync with identical inputs is a no-op (ignores timestamp drift).
    const res2 = loadOrder.syncLoadOrder({
      mods,
      modState,
      stagingPath: staging,
      modsDir,
      gameRoot,
      profile: 'Default',
    });
    assert.strictEqual(res2.written, false);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
