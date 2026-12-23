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

    // last_boot.json lives under _runtime/logs/last_boot.json (not _runtime/last_boot.json)
    // and encodes disabled_mods as a map `{ mod_id: [codes...] }`.
    fs.writeFileSync(
      path.join(logsDir, 'last_boot.json'),
      JSON.stringify({
        schema: 'fablex.last-boot/1',
        fablex_version: '0.1.0',
        disabled_mods: { broken_dep: ['FX-E102'] },
        disabled_reasons: { broken_dep: "It needs 'core'" },
      }),
      'utf8',
    );
    const bootRes = logs.diagnosticsFromRuntimeLogs({ modsDir: tmp });
    assert.strictEqual(bootRes.foundRuntimeLogs, true);
    assert.ok(
      bootRes.diagnostics.some((d) => d.code === 'FX-E102' && d.mods.includes('broken_dep') && d.what.includes("It needs 'core'")),
      `expected FX-E102 from last_boot.json, got ${JSON.stringify(bootRes.diagnostics)}`,
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('planInstall blocks path traversal, reserved Windows names, and mod archives overwriting version.dll or _bin', () => {
  const norm = (insts) => insts.map((i) => ({
    src: i.source.replace(/\\/g, '/'),
    dst: i.destination.replace(/\\/g, '/'),
  }));

  // Case 3 mod archive must NOT be able to drop version.dll or traverse out of FableExtMods.
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'evil_mod/manifest.json',
      'evil_mod/scripts/init.lua',
      'version.dll',
      '../outside.dll',
      'evil_mod/../../escape.dll',
      'C:/Windows/win.ini',
      'evil_mod/nul.txt',
    ])),
    [
      { src: 'evil_mod/manifest.json', dst: 'FableExtMods/evil_mod/manifest.json' },
      { src: 'evil_mod/scripts/init.lua', dst: 'FableExtMods/evil_mod/scripts/init.lua' },
    ],
  );

  // Case 1 mod archive with FableExtMods/ prefix must NOT overwrite _bin, _config, or version.dll.
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'version.dll',
      'FableExtMods/sneaky_mod/manifest.json',
      'FableExtMods/_bin/fablex_core.dll',
      'FableExtMods/_config/fablex.toml',
    ])),
    [
      { src: 'FableExtMods/sneaky_mod/manifest.json', dst: 'FableExtMods/sneaky_mod/manifest.json' },
    ],
  );

  // Reserved Windows device names are rejected as mod IDs and sanitized safely.
  assert.strictEqual(installer.isValidModId('con'), false);
  assert.strictEqual(installer.isValidModId('com1'), false);
  assert.strictEqual(installer.sanitizeModId('con'), 'dropped_mod');
  assert.deepStrictEqual(installer.planInstall(['con/manifest.json']), []);

  // Runtime archive with version.dll + fallback-winhttp/winhttp.dll stages both cleanly
  // without ever placing both version.dll and winhttp.dll at game root simultaneously.
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'version.dll',
      'winhttp.dll',
      'fallback-winhttp/winhttp.dll',
      'FableExtMods/_bin/fablex_core.dll',
    ])),
    [
      { src: 'version.dll', dst: 'version.dll' },
      { src: 'fallback-winhttp/winhttp.dll', dst: 'fallback-winhttp/winhttp.dll' },
      { src: 'FableExtMods/_bin/fablex_core.dll', dst: 'FableExtMods/_bin/fablex_core.dll' },
    ],
  );

  // A winhttp-only framework archive (without version.dll) installs winhttp.dll at root.
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'winhttp.dll',
      'FableExtMods/_bin/fablex_core.dll',
    ])),
    [
      { src: 'winhttp.dll', dst: 'winhttp.dll' },
      { src: 'FableExtMods/_bin/fablex_core.dll', dst: 'FableExtMods/_bin/fablex_core.dll' },
    ],
  );

  // Mod archives must never drop winhttp.dll or fallback-winhttp/winhttp.dll.
  assert.deepStrictEqual(
    norm(installer.planInstall([
      'winhttp.dll',
      'fallback-winhttp/winhttp.dll',
      'FableExtMods/sneaky_mod/manifest.json',
    ])),
    [
      { src: 'FableExtMods/sneaky_mod/manifest.json', dst: 'FableExtMods/sneaky_mod/manifest.json' },
    ],
  );
});

test('a wrapper folder that is not a mod id, with the manifest directly inside, installs under the mod id', () => {
  const files = ['My Swords 1.2/manifest.json', 'My Swords 1.2/scripts/init.lua'];
  assert.strictEqual(installer.rootManifestPath(files), 'My Swords 1.2/manifest.json');
  const plan = installer.planInstall(files, { manifestJsonText: '{"mod_id":"swords"}', modIdHint: 'x' });
  assert.deepStrictEqual(
    plan.map((i) => i.destination.replace(/\\/g, '/')),
    ['FableExtMods/swords/manifest.json', 'FableExtMods/swords/scripts/init.lua'],
  );
  // A valid mod id as the folder name stays as it is.
  assert.strictEqual(
    installer.planInstall(['swords/manifest.json'])[0].destination.replace(/\\/g, '/'),
    'FableExtMods/swords/manifest.json',
  );
});
