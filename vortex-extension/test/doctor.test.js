'use strict';
const test = require('node:test');
const assert = require('node:assert');
const d = require('../lib/doctor');
const { runDoctor } = require('../lib/runner');

// Same shape as `fablex doctor --json` (crates/fablex-cli/src/commands/doctor.rs).
const REPORT = {
  schema_version: 1, ok: false, game_dir: 'C:/Games/Fable', mods_dir: 'C:/Games/Fable/FableExtMods',
  game_exe: 'C:/Games/Fable/Fable.exe', game_version: '1.0.0.0',
  summary: { fail: 1, warn: 1, info: 1, ok: 1 },
  checks: [
    { id: 'game_dir', status: 'ok', title: 'Found the game: Fable.exe' },
    { id: 'id_table', status: 'warn', title: 'Your game version is newer than this FableExt knows about', fix: ['Update FableExt.'], codes: ['FX-E302', 'FX-E304'] },
    { id: 'proxy', status: 'fail', title: "FableExt's version.dll is not next to Fable.exe", details: ['Found it here instead: FableExtMods/version.dll'], fix: ['Move it into C:/Games/Fable.'] },
    { id: 'proton', status: 'info', title: 'Proton note' },
  ],
};

test('buildDoctorArgs asks for vortex mode and the game folder', () => {
  assert.deepStrictEqual(d.buildDoctorArgs('C:/G'), ['doctor', '--json', '--mod-manager', 'vortex', '--game-dir', 'C:/G']);
});

test('parseDoctor reads the report and rejects other output', () => {
  const p = d.parseDoctor(JSON.stringify(REPORT));
  assert.ok(p.ok);
  assert.strictEqual(p.report.checks.length, 4);
  assert.deepStrictEqual(p.report.checks[0].fix, []);
  assert.strictEqual(d.parseDoctor('nope').ok, false);
  // An old fablex without `doctor` (or `check` output) has no checks array.
  assert.match(d.parseDoctor('{"diagnostics":[]}').problem.short, /not available/);
});

test('doctorTestResult puts failures first and is undefined when healthy', () => {
  const r = d.doctorTestResult(d.parseDoctor(JSON.stringify(REPORT)).report);
  assert.strictEqual(r.severity, 'error');
  assert.strictEqual(r.short, "FableExt install: FableExt's version.dll is not next to Fable.exe");
  assert.ok(r.long.indexOf('[FAIL]') < r.long.indexOf('[WARN]'));
  assert.ok(r.long.includes('More: fablex explain FX-E302 / FX-E304'));
  assert.ok(!r.long.includes('Proton note'));

  const warnOnly = { ...REPORT, checks: REPORT.checks.filter((c) => c.status !== 'fail') };
  assert.strictEqual(d.doctorTestResult(d.parseDoctor(JSON.stringify(warnOnly)).report).severity, 'warning');
  const healthy = { ...REPORT, checks: [REPORT.checks[0]] };
  assert.strictEqual(d.doctorTestResult(d.parseDoctor(JSON.stringify(healthy)).report), undefined);
});

test('formatDoctorText lists every check', () => {
  const t = d.formatDoctorText(d.parseDoctor(JSON.stringify(REPORT)).report);
  assert.ok(t.includes('[ OK ] Found the game') && t.includes('[INFO] Proton note') && t.includes('Fix: Move it'));
});

test('runDoctor: exit 1 still parses; missing CLI and timeouts become problems', async () => {
  let seen;
  const exec = (bin, args, opts, cb) => { seen = args; const e = new Error('exit 1'); e.code = 1; cb(e, JSON.stringify(REPORT), ''); };
  let res = await runDoctor({ gameDir: 'C:/G', explicitPath: process.execPath, exec });
  assert.strictEqual(res.report.checks.length, 4);
  assert.strictEqual(seen[seen.length - 1], 'C:/G');
  res = await runDoctor({ gameDir: 'C:/G', env: {} });
  assert.match(res.problem.short, /not found/);
  res = await runDoctor({ gameDir: 'C:/G', explicitPath: process.execPath, exec: (b, a, o, cb) => { const e = new Error('t'); e.killed = true; cb(e, '', ''); } });
  assert.match(res.problem.short, /timed out/);
});
