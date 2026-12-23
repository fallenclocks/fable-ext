'use strict';
const test = require('node:test');
const assert = require('node:assert');
const path = require('path');
const c = require('../lib/check');
const { runCheck } = require('../lib/runner');
const { buildZip } = require('../scripts/package');

const REPORT = {
  schema_version: 1, ok: false, load_order: ['core', 'a', 'b'],
  diagnostics: [
    { code: 'FX-E209', severity: 'error', what: 'Exclusive path collision', mods: ['a', 'b'], why: 'both own x', how_to_fix: 'disable one', location: 'assets/x.bxml' },
    { code: 'FX-E210', severity: 'warning', what: 'Override discards patches', mods: ['b'], why: 'w', how_to_fix: 'f' },
    { code: 'FX-E205', severity: 'info', what: 'LWW', mods: ['a'], why: '', how_to_fix: '' },
    { code: 'FX-E104', severity: 'error', what: 'Cycle', mods: [], why: '', how_to_fix: '' },
  ],
  summary: { errors: 2, warnings: 1, info: 1 },
};
const parse = () => c.parseReport(JSON.stringify(REPORT), 1, '').report;

test('game id', () => {
  assert.ok(c.isFableGame('fable'));
  assert.ok(!c.isFableGame('skyrim'));
  assert.ok(!c.isFableGame(undefined));
});

test('parseReport reads the fablex envelope', () => {
  const r = parse();
  assert.strictEqual(r.diagnostics.length, 4);
  assert.deepStrictEqual(r.loadOrder, ['core', 'a', 'b']);
  assert.strictEqual(r.diagnostics[0].howToFix, 'disable one');
});

test('parseReport handles bad input', () => {
  assert.strictEqual(c.parseReport('nope', 2, 'err').ok, false);
  assert.strictEqual(c.parseReport('[]', 0, '').ok, false);
  assert.strictEqual(c.parseReport('', 0, '').problem.short.includes('malformed'), true);
  assert.deepStrictEqual(c.parseReport('{}', 0, '').report.diagnostics, []);
});

test('severity filtering matches MO2 defaults', () => {
  const d = parse().diagnostics;
  assert.deepStrictEqual(c.filterDiagnostics(d).map((x) => x.code), ['FX-E209', 'FX-E210', 'FX-E104']);
  assert.strictEqual(c.filterDiagnostics(d, { includeWarnings: false }).length, 2);
  assert.strictEqual(c.filterDiagnostics(d, { includeInfo: true }).length, 4);
});

test('formatting', () => {
  const d = parse().diagnostics;
  assert.strictEqual(c.formatShort(d[0]), '[FX-E209] (a, b) Exclusive path collision');
  assert.strictEqual(c.formatShort(d[3]), '[FX-E104] Cycle');
  assert.match(c.formatDetail(d[0]), /Location: assets\/x\.bxml/);
  assert.match(c.formatDetail(d[3]), /Mod\(s\) involved: none/);
});

test('groupByMod lists multi-mod conflicts under each mod', () => {
  const g = c.groupByMod(c.filterDiagnostics(parse().diagnostics));
  assert.deepStrictEqual([...g.keys()], [c.NO_MOD, 'a', 'b'].sort((x, y) => x.localeCompare(y)));
  assert.strictEqual(g.get('b').length, 2);
});

test('test result and notification', () => {
  const d = c.filterDiagnostics(parse().diagnostics);
  const t = c.buildTestResult(d);
  assert.strictEqual(t.severity, 'error');
  assert.match(t.short, /2 errors, 1 warning/);
  assert.match(t.long, /== a ==/);
  assert.strictEqual(c.buildTestResult([]), undefined);
  assert.strictEqual(c.notificationFor([]), null);
  assert.strictEqual(c.notificationFor(d).type, 'error');
  const warnOnly = d.filter((x) => x.severity === 'warning');
  assert.strictEqual(c.buildTestResult(warnOnly).severity, 'warning');
});

test('binary search order and args', () => {
  const o = c.candidateBinaries({ explicitPath: '/x/f', env: { FABLEX_BIN: '/y/f', PATH: '/p' }, modsDir: '/g/FableExtMods', gameDir: '/g', stagingDirs: ['/s/evil'], platform: 'linux' });
  assert.strictEqual(o[0], '/x/f');
  assert.strictEqual(o[1], '/y/f');
  assert.ok(o.includes(path.join('/p', 'fablex')));
  // Folders mods deploy into must never be searched.
  assert.ok(!o.some((p) => p.startsWith('/g') || p.startsWith('/s')));
  const r = c.findBinary({ env: {}, modsDir: '/m', platform: 'linux' }, (p) => p === path.join('/m', '_bin', 'fablex.exe'));
  assert.strictEqual(r.found, null);
  assert.deepStrictEqual(c.buildArgs('/m', '/lo.json'), ['check', '/m', '--json', '--load-order', '/lo.json']);
  assert.deepStrictEqual(c.buildArgs('/m'), ['check', '/m', '--json']);
});

test('runCheck with a fake exec (non-zero exit still parses JSON)', async () => {
  const exec = (bin, args, opts, cb) => { const e = new Error('exit 1'); e.code = 1; cb(e, JSON.stringify(REPORT), ''); };
  const res = await runCheck({ modsDir: '/m', explicitPath: process.execPath, exec });
  assert.strictEqual(res.diagnostics.length, 3);
  assert.deepStrictEqual(res.problems, []);
});

test('runCheck reports missing CLI, timeout and bad JSON', async () => {
  let res = await runCheck({ modsDir: '/nonexistent', env: {} });
  assert.match(res.problems[0].short, /not found/);
  res = await runCheck({ modsDir: '/m', explicitPath: process.execPath, exec: (b, a, o, cb) => { const e = new Error('t'); e.killed = true; cb(e, '', ''); } });
  assert.match(res.problems[0].short, /timed out/);
  res = await runCheck({ modsDir: '/m', explicitPath: process.execPath, exec: (b, a, o, cb) => cb(null, 'garbage', '') });
  assert.match(res.problems[0].short, /malformed/);
});

test('zip writer emits a valid archive signature', () => {
  const z = buildZip([{ name: 'a.txt', data: Buffer.from('hi') }]);
  assert.strictEqual(z.readUInt32LE(0), 0x04034b50);
  assert.strictEqual(z.readUInt32LE(z.length - 22), 0x06054b50);
});

test('content ratings are carried and listed, never filtered', () => {
  const r = c.parseReport(JSON.stringify({ ...REPORT, content_ratings: { a: 'mature', b: 'general', core: 'odd' } }), 1, '').report;
  assert.deepStrictEqual(r.contentRatings, { a: 'mature', b: 'general', core: 'general' });
  assert.deepStrictEqual(c.matureMods(r.contentRatings), ['a']);
  assert.strictEqual(r.diagnostics.length, 4);
  assert.match(c.formatReportText(r.diagnostics, r.contentRatings), /Content rating mature: a/);
  assert.match(c.formatReportText([], r.contentRatings), /no problems\.\nContent rating mature: a/);
  assert.deepStrictEqual(c.parseReport(JSON.stringify(REPORT), 0, '').report.contentRatings, {});
});

test('staging content rating reads mod manifests', () => {
  const files = {
    [path.join('/s', 'body_mod', 'manifest.json')]: '{"mod_id":"body_mod","content_rating":"mature"}',
    [path.join('/t', 'FableExtMods', 'plain', 'manifest.json')]: '{"mod_id":"plain"}',
  };
  const dirs = { '/s': ['body_mod'], '/t': ['FableExtMods'], [path.join('/t', 'FableExtMods')]: ['plain'] };
  const fsLike = {
    readdirSync: (d) => { if (!dirs[d]) throw new Error('ENOENT'); return dirs[d]; },
    existsSync: (p) => p in files,
    readFileSync: (p) => files[p],
  };
  assert.strictEqual(c.stagingContentRating('/s', fsLike), 'mature');
  assert.strictEqual(c.stagingContentRating('/t', fsLike), 'general');
  assert.strictEqual(c.stagingContentRating('/missing', fsLike), 'general');
  assert.strictEqual(c.ratingFromManifestText('not json'), 'general');
});

test('switched_off names the mods that will be off and the one that stays', () => {
  const off = { b: { code: 'FX-E209', reason: 'Cannot be used with a.', kept: 'a' }, c: { code: 'FX-E102', reason: 'Needs b.' } };
  const r = c.parseReport(JSON.stringify({ ...REPORT, switched_off: off }), 1, '').report;
  const text = c.formatReportText(r.diagnostics, r.contentRatings, r.switchedOff);
  assert.ok(text.includes("- b: Cannot be used with a. 'a' stays on. (FX-E209)"), text);
  assert.ok(text.includes('- c: Needs b. (FX-E102)'), text);
  assert.ok(c.notificationFor(r.diagnostics, r.switchedOff).message.endsWith('b, c'));
  // An older fablex does not send the field.
  assert.deepStrictEqual(parse().switchedOff, []);
});
