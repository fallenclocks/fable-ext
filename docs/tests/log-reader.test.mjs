// Tests for src/lib/log-reader.mjs, the parser behind the "Read a log" page.
// Run: npm --prefix docs test
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { deflateRawSync } from 'node:zlib';
import { formatPlainSummary, parseLines, readProxyBoot, summarizeFile, summarizeText } from '../src/lib/log-reader.mjs';

const catalog = JSON.parse(readFileSync(new URL('../src/data/fx-codes.json', import.meta.url), 'utf8'));
const line = (o) => JSON.stringify(o);

const oldSession = [
  line({ code: 'FX-I001', level: 'info', message: 'Stage 0 boot', fablex_version: '0.0.9' }),
  line({ code: 'FX-E304', level: 'error', message: 'old problem' }),
];
const session = [
  line({ code: 'FX-I001', level: 'info', message: 'Stage 0 boot', exe: 'Fable.exe', fablex_version: '0.1.0' }),
  line({ code: 'FX-I002', level: 'info', exe_version: '1.0.2.0', steam_build_id: 1234567, steam_app_id: 1 }),
  line({ code: 'FX-E103', level: 'error', message: 'Made for another game version', mods: ['better_hud', 'hud_lib'] }),
  line({ code: 'FX-E407', level: 'warn', message: "Mod 'better_hud' disabled for this session: missing hud_lib", mod_id: 'better_hud', disabled: true, cause_codes: ['FX-E103'] }),
  line({ code: 'FX-W410', level: 'warn', mod_id: 'slow_mod', message: 'over budget', quarantined: false }),
  line({ code: 'FX-W410', level: 'warn', mod_id: 'slow_mod', message: 'over budget', quarantined: true }),
  line({ code: 'FX-E310', level: 'warn', message: 'overlay off on purpose' }),
  line({ code: 'FX-I003', level: 'info' }),
  'not json at all',
];

test('summarizes the last game start of a log', () => {
  const s = summarizeText([...oldSession, ...session].join('\n'), catalog);
  assert.equal(s.source, 'log');
  assert.equal(s.sessions, 2);
  assert.equal(s.fablexVersion, '0.1.0');
  assert.equal(s.gameBuild.exe_version, '1.0.2.0');
  assert.equal(s.gameBuild.steam_build_id, 1234567);
  assert.match(s.stage, /Mods loaded/);
  assert.equal(s.blockedBy, null);
  // FX-E304 belongs to the older session; FX-E310 is hidden noise.
  assert.deepEqual(s.problems.map((p) => p.code).sort(), ['FX-E103', 'FX-E407', 'FX-W410']);
});

test('groups problems by code, errors first, with mods and catalog help', () => {
  const s = summarizeText(session.join('\n'), catalog);
  const codes = s.problems.map((p) => `${p.level}:${p.code}`);
  assert.equal(codes[0], 'error:FX-E103');
  assert.ok(codes.includes('warn:FX-W410'));
  const e103 = s.problems.find((p) => p.code === 'FX-E103');
  assert.deepEqual(e103.mods, ['better_hud', 'hud_lib']);
  assert.ok(e103.help && e103.help.player_steps.length > 0, 'catalog help attached');
  const w410 = s.problems.find((p) => p.code === 'FX-W410');
  assert.equal(w410.count, 2);
  assert.deepEqual(w410.mods, ['slow_mod']);
  assert.ok(!s.problems.some((p) => p.code === 'FX-E310'));
});

test('lists disabled and quarantined mods once each', () => {
  const s = summarizeText(session.join('\n'), catalog);
  assert.deepEqual(s.disabledMods.map((m) => m.mod_id), ['better_hud', 'slow_mod']);
  assert.deepEqual(s.disabledMods[0].codes, ['FX-E103']);
});

test('reports a blocking code', () => {
  const s = summarizeText(
    [line({ code: 'FX-I001', level: 'info' }), line({ code: 'FX-E501', level: 'error', message: 'kill switch' })].join('\n'),
    catalog,
  );
  assert.equal(s.blockedBy, 'FX-E501');
  assert.match(s.stage, /never finished loading/);
});

test('reads codes from pasted plain text', () => {
  const recs = parseLines('2026-02-18 12:00 WARN something FX-W411 slow\nhello\n[error] FX-E103 missing dep');
  assert.deepEqual(recs.map((r) => `${r.level}:${r.code}`), ['warn:FX-W411', 'error:FX-E103']);
  const s = summarizeText('random text', catalog);
  assert.equal(s.source, 'empty');
});

test('every code the reader treats specially is in the catalog', () => {
  const known = new Set(catalog.map((h) => h.code));
  for (const c of ['FX-I001', 'FX-I002', 'FX-W002', 'FX-I003', 'FX-I004', 'FX-E407', 'FX-E501', 'FX-E502', 'FX-E503', 'FX-E504', 'FX-W001', 'FX-E310', 'FX-W503', 'FX-E405']) {
    assert.ok(known.has(c), `${c} missing from fx-codes.json`);
  }
});

/** Builds a zip the way the runtime's crash reporter does (deflated entries). */
function zip(files) {
  const parts = [];
  const central = [];
  let offset = 0;
  for (const [name, text] of Object.entries(files)) {
    const nameBuf = Buffer.from(name);
    const raw = Buffer.from(text);
    const data = deflateRawSync(raw);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(8, 8);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    const cd = Buffer.alloc(46);
    cd.writeUInt32LE(0x02014b50, 0);
    cd.writeUInt16LE(20, 4);
    cd.writeUInt16LE(20, 6);
    cd.writeUInt16LE(8, 10);
    cd.writeUInt32LE(data.length, 20);
    cd.writeUInt32LE(raw.length, 24);
    cd.writeUInt16LE(nameBuf.length, 28);
    cd.writeUInt32LE(offset, 42);
    parts.push(local, nameBuf, data);
    central.push(cd, nameBuf);
    offset += 30 + nameBuf.length + data.length;
  }
  const cdBuf = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(files).length, 8);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(cdBuf.length, 12);
  end.writeUInt32LE(offset, 16);
  return new Uint8Array(Buffer.concat([...parts, cdBuf, end]));
}

test('reads a crash report zip', async () => {
  const bytes = zip({
    'crash.dmp': 'MDMP',
    'attribution.json': JSON.stringify({ error_code: 'FX-E405', mod_id: 'bad_native', callback_site: 'on_tick', exception_code: '0xC0000005', exception_address: '0x1', thread_id: 7 }),
    'environment.json': JSON.stringify({ game_build: { exe_version: '1.0.2.0', steam_build_id: 99 }, boot_stage: 2, fablex_version: '0.1.0' }),
    'recent_logs.jsonl': [line({ code: 'FX-I003', level: 'info' }), line({ code: 'FX-W411', level: 'warn', mod_id: 'slowpoke' })].join('\n'),
  });
  const s = await summarizeFile(bytes, catalog);
  assert.equal(s.source, 'crash');
  assert.equal(s.crash.mod_id, 'bad_native');
  assert.equal(s.fablexVersion, '0.1.0');
  assert.equal(s.gameBuild.steam_build_id, 99);
  assert.equal(s.problems[0].code, 'FX-E405');
  assert.deepEqual(s.problems[0].mods, ['bad_native']);
  assert.ok(s.problems.some((p) => p.code === 'FX-W411'));
});

test('reads log bytes that are not a zip', async () => {
  const s = await summarizeFile(new TextEncoder().encode(session.join('\n')), catalog);
  assert.equal(s.source, 'log');
  assert.equal(s.fablexVersion, '0.1.0');
});

test('reads Sledgehammer attribution fields, causal.json suspects, and crash.dmp warning', async () => {
  const bytes = zip({
    'crash.dmp': 'MDMP',
    'SUMMARY.txt': 'Faulting mod: combat_overhaul\n',
    'attribution.json': JSON.stringify({
      status: 'guarded',
      owner: 'combat_overhaul',
      site: 'on_tick',
      exception_code: '0xC0000005',
    }),
    'causal.json': JSON.stringify({
      schema: 'fablex.causal-summary/1',
      suspects: [
        { mod_id: 'combat_overhaul', link: 'guarded', confidence: 'high', boundary: 'native_callback', site: 'on_tick' },
        { mod_id: 'weapon_mesh', link: 'recent', confidence: 'medium', boundary: 'vfs_serve', site: 'meshes/sword.mesh' },
      ],
    }),
  });
  const s = await summarizeFile(bytes, catalog);
  assert.equal(s.source, 'crash');
  assert.equal(s.hasCrashDump, true);
  assert.equal(s.crash.mod_id, 'combat_overhaul');
  assert.equal(s.crash.callback_site, 'on_tick');
  assert.equal(s.causalSuspects.length, 2);
  assert.equal(s.causalSuspects[0].mod_id, 'combat_overhaul');
  assert.match(s.summaryText, /combat_overhaul/);

  const plain = formatPlainSummary(s);
  assert.match(plain, /combat_overhaul/);
  assert.match(plain, /FX-E405/);
});

test('reads a fablex doctor bug bundle zip with doctor.json and latest_crash', async () => {
  const bytes = zip({
    'doctor.json': JSON.stringify({
      schema_version: 1,
      ok: false,
      checks: [
        { id: 'proxy', status: 'fail', title: 'version.dll missing', fix: ['Copy version.dll'], codes: ['FX-E302'] },
        { id: 'mods', status: 'ok', title: 'Mods folder found' },
      ],
    }),
    'fablex.jsonl': [
      line({ code: 'FX-I001', level: 'info', fablex_version: '0.1.0' }),
      line({ code: 'FX-W411', level: 'warn', mod_id: 'heavy_ai', message: 'slow tick' }),
    ].join('\n'),
    'last_boot.json': JSON.stringify({ runtime: 'sledgehammer', safe_mode: 'none', fablex_version: '0.1.0' }),
    'latest_crash/causal.json': JSON.stringify({
      suspects: [{ mod_id: 'heavy_ai', link: 'in_flight', confidence: 'high', boundary: 'lua_tick', site: 'on_tick' }],
    }),
  });
  const s = await summarizeFile(bytes, catalog);
  assert.equal(s.source, 'bundle');
  assert.equal(s.hasCrashDump, false);
  assert.equal(s.fablexVersion, '0.1.0');
  assert.equal(s.doctorChecks.length, 1);
  assert.equal(s.doctorChecks[0].id, 'proxy');
  assert.equal(s.doctorChecks[0].status, 'fail');
  assert.equal(s.causalSuspects.length, 1);
  assert.equal(s.causalSuspects[0].mod_id, 'heavy_ai');
  assert.ok(s.problems.some((p) => p.code === 'FX-W411'));
});

test('explains proxy_boot.txt, the only file left when the core cannot load', () => {
  const boot = (err, found, rc) =>
    `ts_unix=1797980000 boot_path=worker load_err=${err} bootstrap_found=${found} bootstrap_rc=${rc} core_path=C:\\Games\\Fable\\FableExtMods\\_bin\\fablex_core.dll\n`;
  const missing = summarizeText(boot(126, 0, 'none'), catalog);
  assert.equal(missing.source, 'proxy');
  assert.match(missing.stage, /error 126.*missing/);
  assert.equal(missing.proxyOk, false);
  assert.match(readProxyBoot(boot(4551, 0, 'none')).message, /Smart App Control/);
  assert.match(readProxyBoot(boot(0, 1, 'running')).message, /closed or crashed/);
  assert.equal(readProxyBoot(boot(0, 1, '0')).ok, true);
  assert.equal(readProxyBoot(boot(0, 1, '-2')).ok, true);
  assert.match(readProxyBoot(boot(0, 1, '-2')).message, /crash reporter/);
  assert.equal(readProxyBoot(boot(0, 1, '-100')).ok, false);
  assert.equal(readProxyBoot('{"code":"FX-I001"}'), null);
});
