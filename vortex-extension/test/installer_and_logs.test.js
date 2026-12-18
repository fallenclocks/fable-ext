'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const installer = require('../lib/installer');
const logs = require('../lib/logs');
const { runCheck } = require('../lib/runner');

test('detectSupported accepts FableExt mods and runtime zips, skips FOMOD and other games', () => {
  assert.strictEqual(installer.detectSupported(['my_mod/manifest.json'], 'skyrimse').supported, false);
  assert.strictEqual(installer.detectSupported(['fomod/ModuleConfig.xml', 'a/manifest.json'], 'fable').supported, false);
  assert.strictEqual(installer.detectSupported(['oakvale_eco/manifest.json'], 'fable').supported, true);
  assert.strictEqual(installer.detectSupported(['version.dll', 'FableExtMods/_bin/fablex_core.dll'], 'fable').supported, true);
  assert.strictEqual(installer.detectSupported(['manifest.json', 'scripts/init.lua'], 'fable').supported, true);
});

test('planInstall normalizes mod folders, wrappers, root manifest zips, and runtime version.dll', () => {
  const norm = (insts) => insts.map((i) => ({
    src: i.source.replace(/\\/g, '/'),
    dst: i.destination.replace(/\\/g, '/'),
  }));

  // 1. Standard <mod_id>/manifest.json -> FableExtMods/<mod_id>/...
  assert.deepStrictEqual(
    norm(installer.planInstall(['oakvale_eco/manifest.json', 'oakvale_eco/scripts/init.lua'])),
    [
      { src: 'oakvale_eco/manifest.json', dst: 'FableExtMods/oakvale_eco/manifest.json' },
      { src: 'oakvale_eco/scripts/init.lua', dst: 'FableExtMods/oakvale_eco/scripts/init.lua' },
    ],
  );

  // 2. Single wrapper folder + runtime zip with version.dll -> game root & FableExtMods/_bin/...
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'FableExt-v0.1.0/version.dll',
      'FableExt-v0.1.0/INSTALL.txt',
      'FableExt-v0.1.0/FableExtMods/_bin/fablex_core.dll',
      'FableExt-v0.1.0/FableExtMods/_config/fablex.example.toml',
    ])),
    [
      { src: 'FableExt-v0.1.0/version.dll', dst: 'version.dll' },
      { src: 'FableExt-v0.1.0/FableExtMods/_bin/fablex_core.dll', dst: 'FableExtMods/_bin/fablex_core.dll' },
      { src: 'FableExt-v0.1.0/FableExtMods/_config/fablex.example.toml', dst: 'FableExtMods/_config/fablex.example.toml' },
    ],
  );

  // 3. Casual root-level manifest.json + scripts/init.lua
  assert.deepStrictEqual(
    norm(installer.planInstall(['manifest.json', 'scripts/init.lua'], {
      manifestJsonText: JSON.stringify({ schema_version: 1, mod_id: 'casual_tweaks', name: 'Casual', version: '1.0.0' }),
    })),
    [
      { src: 'manifest.json', dst: 'FableExtMods/casual_tweaks/manifest.json' },
      { src: 'scripts/init.lua', dst: 'FableExtMods/casual_tweaks/scripts/init.lua' },
    ],
  );
});

test('pure-JS log reader and runCheck fallback surface FX diagnostics without fablex CLI', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'fablex-vortex-test-'));
  try {
    const logsDir = path.join(tmp, '_runtime', 'logs');
    fs.mkdirSync(logsDir, { recursive: true });
    fs.writeFileSync(
      path.join(logsDir, 'fablex.log'),
      '[WARN] old_combat: 2 game addresses not found after patch (FX-E304)\n',
      'utf8',
    );
    fs.writeFileSync(
      path.join(logsDir, 'fablex.jsonl'),
      [
        JSON.stringify({ code: 'FX-I001', level: 'info', component: 'fablex-stage', message: 'Stage 0 boot' }),
        JSON.stringify({ code: 'FX-E304', level: 'warn', mod_id: 'old_combat', message: '2 game addresses not found after patch' }),
      ].join('\n') + '\n',
      'utf8',
    );

    const plain = logs.readPlainLogText({ modsDir: tmp });
    assert.strictEqual(plain.found, true);
    assert.match(plain.text, /old_combat: 2 game addresses not found after patch \(FX-E304\)/);

    const res = await runCheck({ modsDir: tmp, env: {} });
    assert.strictEqual(res.fromRuntimeLogs, true);
    assert.strictEqual(res.problems.length, 0);
    assert.strictEqual(res.diagnostics.length, 1);
    assert.strictEqual(res.diagnostics[0].code, 'FX-E304');
    assert.deepStrictEqual(res.diagnostics[0].mods, ['old_combat']);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
