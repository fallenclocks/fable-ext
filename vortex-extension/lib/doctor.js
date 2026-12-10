'use strict';
// Pure helpers for `fablex doctor --json` (install checks). No Vortex or Electron
// dependencies, so they are unit-tested with node --test.

const STATUS_RANK = { fail: 0, warn: 1, info: 2, ok: 3 };

function buildDoctorArgs(gameDir) {
  // Vortex deploys mods into FableExtMods as links, so the doctor can see and check them.
  return ['doctor', '--json', '--mod-manager', 'vortex', '--game-dir', gameDir];
}

// Returns { ok:true, report } or { ok:false, problem }.
function parseDoctor(stdout) {
  let payload;
  try {
    payload = JSON.parse((stdout || '').trim());
  } catch (err) {
    return { ok: false, problem: { short: 'fablex doctor returned malformed JSON', long: `JSON parse error: ${err.message}` } };
  }
  if (!payload || typeof payload !== 'object' || !Array.isArray(payload.checks)) {
    return { ok: false, problem: { short: 'fablex doctor is not available in this fablex version', long: 'Update the FableExt CLI (fablex) to get install checks.' } };
  }
  const str = (v) => (typeof v === 'string' ? v : '');
  const list = (v) => (Array.isArray(v) ? v.map(String) : []);
  const checks = payload.checks
    .filter((c) => c && typeof c === 'object')
    .map((c) => ({
      id: str(c.id),
      status: c.status in STATUS_RANK ? c.status : 'warn',
      title: str(c.title) || 'FableExt install check',
      details: list(c.details),
      fix: list(c.fix),
      codes: list(c.codes),
    }));
  return { ok: true, report: { ok: payload.ok === true, gameDir: str(payload.game_dir), checks } };
}

function problemChecks(report) {
  return report.checks
    .filter((c) => c.status === 'fail' || c.status === 'warn')
    .sort((a, b) => STATUS_RANK[a.status] - STATUS_RANK[b.status]);
}

function formatCheck(c) {
  const tag = { ok: '[ OK ]', info: '[INFO]', warn: '[WARN]', fail: '[FAIL]' }[c.status];
  const lines = [`${tag} ${c.title}`];
  for (const d of c.details) lines.push(`       ${d}`);
  c.fix.forEach((f, i) => lines.push(`       ${i === 0 ? 'Fix:' : '    '} ${f}`));
  if (c.codes.length) lines.push(`       More: fablex explain ${c.codes.join(' / ')}`);
  return lines.join('\n');
}

function formatDoctorText(report) {
  const problems = problemChecks(report);
  const out = ['FableExt doctor', ''];
  for (const c of report.checks) out.push(c.status === 'ok' ? `[ OK ] ${c.title}` : formatCheck(c));
  out.push('');
  out.push(problems.length ? 'Fix the [FAIL] lines first, from the top, then run the doctor again.' : 'Everything FableExt can check looks right.');
  return out.join('\n');
}

// Shape for context.registerTest: undefined when healthy.
function doctorTestResult(report) {
  const problems = problemChecks(report);
  if (!problems.length) return undefined;
  const fails = problems.filter((c) => c.status === 'fail').length;
  return {
    severity: fails ? 'error' : 'warning',
    short: fails ? `FableExt install: ${problems[0].title}` : `FableExt install: ${problems.length} warning${problems.length === 1 ? '' : 's'}`,
    long: problems.map(formatCheck).join('\n\n'),
  };
}

module.exports = { buildDoctorArgs, parseDoctor, problemChecks, formatCheck, formatDoctorText, doctorTestResult };
