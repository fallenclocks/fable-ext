'use strict';
// Pure helpers: no Vortex or Electron dependencies. Mirrors
// mo2-plugin/fablex_diagnose.py (`fablex check <mods_dir> --json`).

const path = require('path');

// TODO: confirm against the Fable game-support extension once it exists.
// "fable" matches GameShortName in mo2-plugin/game_fable.py. Do not add Steam
// AppIDs here (placeholder AppID tracked in issue #38).
const FABLE_GAME_ID = 'fable';

const SEVERITY_RANK = { error: 0, warning: 1, info: 2 };
const NO_MOD = '(load order / global)';

function isFableGame(gameId) {
  return typeof gameId === 'string' && gameId.toLowerCase() === FABLE_GAME_ID;
}

function allowedSeverities({ includeWarnings = true, includeInfo = false } = {}) {
  const s = new Set(['error']);
  if (includeWarnings) s.add('warning');
  if (includeInfo) s.add('info');
  return s;
}

function exeNames(platform) {
  return platform === 'win32' ? ['fablex.exe', 'fablex'] : ['fablex', 'fablex.exe'];
}

// Candidate CLI locations in priority order. Search order matches the MO2
// plugin: explicit setting, FABLEX_BIN, <mods>/_bin, game dir, then PATH.
function candidateBinaries({ explicitPath, env = {}, modsDir, gameDir, stagingDirs = [], platform = process.platform }) {
  const out = [];
  if (explicitPath && explicitPath.trim()) out.push(explicitPath.trim());
  if (env.FABLEX_BIN && env.FABLEX_BIN.trim()) out.push(env.FABLEX_BIN.trim());
  const dirs = [];
  if (modsDir) dirs.push(path.join(modsDir, '_bin'));
  for (const s of stagingDirs) dirs.push(s, path.join(s, '_bin'));
  if (gameDir) dirs.push(gameDir);
  for (const d of dirs) for (const n of exeNames(platform)) out.push(path.join(d, n));
  for (const d of (env.PATH || '').split(platform === 'win32' ? ';' : ':')) {
    if (!d) continue;
    for (const n of exeNames(platform)) out.push(path.join(d, n));
  }
  return out;
}

function findBinary(opts, isFile) {
  const candidates = candidateBinaries(opts);
  return { found: candidates.find((c) => isFile(c)) || null, searched: candidates };
}

function buildArgs(modsDir, loadOrderPath) {
  const args = ['check', modsDir, '--json'];
  if (loadOrderPath) args.push('--load-order', loadOrderPath);
  return args;
}

// Parse CLI stdout. Returns { ok:true, report } or { ok:false, problem }.
function parseReport(stdout, exitCode, stderr) {
  const text = (stdout || '').trim();
  let payload;
  try {
    payload = JSON.parse(text);
  } catch (err) {
    const snippet = (text || (stderr || '').trim()).slice(0, 400) || '<empty>';
    return {
      ok: false,
      problem: {
        short: `fablex check returned malformed JSON (exit ${exitCode})`,
        long: `JSON parse error: ${err.message}\nOutput snippet: ${snippet}`,
      },
    };
  }
  if (payload === null || typeof payload !== 'object' || Array.isArray(payload)) {
    return { ok: false, problem: { short: 'fablex check returned non-object JSON', long: 'Expected a JSON object.' } };
  }
  const diagnostics = (Array.isArray(payload.diagnostics) ? payload.diagnostics : [])
    .filter((d) => d && typeof d === 'object' && !Array.isArray(d))
    .map(normalizeDiagnostic);
  return {
    ok: true,
    report: {
      schemaVersion: payload.schema_version,
      passed: payload.ok === true,
      loadOrder: Array.isArray(payload.load_order) ? payload.load_order.map(String) : [],
      diagnostics,
      exitCode,
      stderr: (stderr || '').trim(),
    },
  };
}

function normalizeDiagnostic(d) {
  const sev = String(d.severity || 'error').toLowerCase();
  return {
    code: String(d.code || 'FX-E000'),
    severity: sev in SEVERITY_RANK ? sev : 'error',
    what: String(d.what || 'Unspecified diagnostic'),
    why: String(d.why || ''),
    howToFix: String(d.how_to_fix || ''),
    location: typeof d.location === 'string' && d.location.trim() ? d.location.trim() : '',
    mods: Array.isArray(d.mods) ? d.mods.map(String) : [],
  };
}

function filterDiagnostics(diags, options) {
  const allowed = allowedSeverities(options);
  return diags.filter((d) => allowed.has(d.severity));
}

function formatShort(d) {
  return d.mods.length ? `[${d.code}] (${d.mods.join(', ')}) ${d.what}` : `[${d.code}] ${d.what}`;
}

function formatDetail(d) {
  const lines = [
    `Code: ${d.code} (${d.severity})`,
    `What failed: ${d.what}`,
    `Mod(s) involved: ${d.mods.length ? d.mods.join(', ') : 'none'}`,
  ];
  if (d.why) lines.push(`Why: ${d.why}`);
  if (d.howToFix) lines.push(`How to fix: ${d.howToFix}`);
  if (d.location) lines.push(`Location: ${d.location}`);
  return lines.join('\n');
}

function countBySeverity(diags) {
  const c = { error: 0, warning: 0, info: 0 };
  for (const d of diags) c[d.severity] += 1;
  return c;
}

// Group diagnostics by mod id; a multi-mod conflict appears under each mod.
function groupByMod(diags) {
  const map = new Map();
  for (const d of diags) {
    for (const m of d.mods.length ? d.mods : [NO_MOD]) {
      if (!map.has(m)) map.set(m, []);
      map.get(m).push(d);
    }
  }
  return new Map([...map.entries()].sort((a, b) => a[0].localeCompare(b[0])));
}

function sortBySeverity(diags) {
  return [...diags].sort((a, b) => SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity] || a.code.localeCompare(b.code));
}

function summaryLine(counts) {
  const parts = [];
  if (counts.error) parts.push(`${counts.error} error${counts.error === 1 ? '' : 's'}`);
  if (counts.warning) parts.push(`${counts.warning} warning${counts.warning === 1 ? '' : 's'}`);
  if (counts.info) parts.push(`${counts.info} info`);
  return parts.length ? parts.join(', ') : 'no problems';
}

// Full text for the details dialog / registerTest long description.
function formatReportText(diags) {
  if (!diags.length) return 'fablex check found no problems.';
  const out = [`fablex check: ${summaryLine(countBySeverity(diags))}`, ''];
  for (const [mod, list] of groupByMod(sortBySeverity(diags))) {
    out.push(`== ${mod} ==`);
    for (const d of list) out.push(formatDetail(d), '');
  }
  return out.join('\n').trimEnd();
}

// Shape for context.registerTest: undefined when healthy, else a failed test.
function buildTestResult(diags) {
  if (!diags.length) return undefined;
  const counts = countBySeverity(diags);
  return {
    severity: counts.error ? 'error' : 'warning',
    short: `FableExt: ${summaryLine(counts)} found by fablex check`,
    long: formatReportText(diags),
  };
}

function notificationFor(diags) {
  if (!diags.length) return null;
  const counts = countBySeverity(diags);
  const mods = [...groupByMod(diags).keys()].filter((m) => m !== NO_MOD);
  const message = `${summaryLine(counts)}` + (mods.length ? ` affecting ${mods.slice(0, 5).join(', ')}${mods.length > 5 ? ', ...' : ''}` : '');
  return { type: counts.error ? 'error' : 'warning', title: 'FableExt conflicts detected', message };
}

module.exports = {
  FABLE_GAME_ID, NO_MOD, isFableGame, allowedSeverities, candidateBinaries, findBinary, buildArgs,
  parseReport, normalizeDiagnostic, filterDiagnostics, formatShort, formatDetail, countBySeverity,
  groupByMod, sortBySeverity, summaryLine, formatReportText, buildTestResult, notificationFor,
};
