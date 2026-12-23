'use strict';
// Pure-JS reader for `_runtime/logs/fablex.log`, `_runtime/logs/fablex.jsonl`, and
// `_runtime/logs/last_boot.json` so Vortex users get plain-English diagnostics and log
// viewing even when the standalone `fablex` CLI is not installed on PATH.

const fs = require('fs');
const path = require('path');
const check = require('./check');

function mapLevelToSeverity(level, code) {
  const low = String(level || '').toLowerCase();
  if (low === 'error' || (code && String(code).startsWith('FX-E'))) return 'error';
  if (low === 'warn' || low === 'warning' || (code && String(code).startsWith('FX-W'))) return 'warning';
  return 'info';
}

// Extracts normalized check-shaped diagnostics from `_runtime/logs/fablex.jsonl` and
// `_runtime/logs/last_boot.json` when `fablex` CLI is unavailable.
function diagnosticsFromRuntimeLogs({ modsDir, fsLike = fs, includeWarnings = true, includeInfo = false }) {
  const jsonlPath = path.join(modsDir, '_runtime', 'logs', 'fablex.jsonl');
  const lastBootPath = path.join(modsDir, '_runtime', 'logs', 'last_boot.json');
  const rawDiags = [];
  const seen = new Set();

  const pushUnique = (d) => {
    const norm = check.normalizeDiagnostic(d);
    const key = `${norm.code}|${norm.mods.join(',')}|${norm.what}`;
    if (!seen.has(key)) {
      seen.add(key);
      rawDiags.push(norm);
    }
  };

  let hasAnyRuntimeArtifact = false;
  try {
    if (fsLike.existsSync(jsonlPath)) {
      hasAnyRuntimeArtifact = true;
      const lines = fsLike.readFileSync(jsonlPath, 'utf8').split(/\r?\n/);
      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        let obj;
        try { obj = JSON.parse(trimmed); } catch (_) { continue; }
        if (!obj || typeof obj !== 'object') continue;
        const code = typeof obj.code === 'string'
          ? obj.code
          : (Array.isArray(obj.codes) && obj.codes[0] ? String(obj.codes[0]) : '');
        const severity = mapLevelToSeverity(obj.level, code);
        if (severity === 'info' && !code) continue;
        const mods = Array.isArray(obj.mods)
          ? obj.mods.map(String)
          : (typeof obj.mod_id === 'string' && obj.mod_id ? [obj.mod_id] : []);
        const what = String(obj.message || obj.reason || obj.what || '').trim();
        if (!what) continue;
        pushUnique({
          code: code || (severity === 'error' ? 'FX-E000' : 'FX-W000'),
          severity,
          what,
          why: typeof obj.why === 'string' ? obj.why : (typeof obj.reason === 'string' ? obj.reason : ''),
          how_to_fix: typeof obj.how_to_fix === 'string' ? obj.how_to_fix : (typeof obj.fix === 'string' ? obj.fix : ''),
          mods,
        });
      }
    }
  } catch (_) {
    // non-fatal
  }

  try {
    if (fsLike.existsSync(lastBootPath)) {
      hasAnyRuntimeArtifact = true;
      const boot = JSON.parse(fsLike.readFileSync(lastBootPath, 'utf8'));
      if (boot && Array.isArray(boot.disabled_mods)) {
        for (const entry of boot.disabled_mods) {
          if (!entry || typeof entry !== 'object') continue;
          const modId = typeof entry.mod_id === 'string' ? entry.mod_id : '';
          const codes = Array.isArray(entry.codes) ? entry.codes.map(String) : [];
          const code = codes[0] || 'FX-E407';
          const reason = typeof entry.reason === 'string' && entry.reason
            ? entry.reason
            : `Mod '${modId || 'unknown'}' was disabled during the last launch`;
          pushUnique({
            code,
            severity: mapLevelToSeverity('warn', code),
            what: modId ? `${modId} disabled: ${reason}` : reason,
            mods: modId ? [modId] : [],
          });
        }
      } else if (boot && boot.disabled_mods && typeof boot.disabled_mods === 'object') {
        const reasons = boot.disabled_reasons && typeof boot.disabled_reasons === 'object' ? boot.disabled_reasons : {};
        for (const [modId, rawCodes] of Object.entries(boot.disabled_mods)) {
          const codes = Array.isArray(rawCodes) ? rawCodes.map(String) : [];
          const code = codes[0] || 'FX-E407';
          pushUnique({
            code,
            severity: mapLevelToSeverity('warn', code),
            what: typeof reasons[modId] === 'string' && reasons[modId]
              ? `'${modId}' was off at the last game start: ${reasons[modId]}`
              : `'${modId}' was off at the last game start (${codes.join(', ') || code})`,
            mods: [modId],
          });
        }
      }
    }
  } catch (_) {
    // non-fatal
  }

  return {
    foundRuntimeLogs: hasAnyRuntimeArtifact,
    diagnostics: check.filterDiagnostics(rawDiags, { includeWarnings, includeInfo }),
  };
}

// Reads `_runtime/logs/fablex.log` (preferring the human-readable plain-text mirror,
// falling back to formatting `fablex.jsonl`) for Vortex's "View FableExt Log" dialog.
function readPlainLogText({ modsDir, fsLike = fs, maxLines = 200 }) {
  const plainPath = path.join(modsDir, '_runtime', 'logs', 'fablex.log');
  const jsonlPath = path.join(modsDir, '_runtime', 'logs', 'fablex.jsonl');

  try {
    if (fsLike.existsSync(plainPath)) {
      const lines = fsLike.readFileSync(plainPath, 'utf8').split(/\r?\n/).filter(Boolean);
      const tail = lines.slice(-maxLines);
      return {
        found: true,
        source: plainPath,
        text: tail.length ? tail.join('\n') : '(fablex.log is empty)',
      };
    }
  } catch (_) {
    // fall through to jsonl
  }

  try {
    if (fsLike.existsSync(jsonlPath)) {
      const lines = fsLike.readFileSync(jsonlPath, 'utf8').split(/\r?\n/).filter(Boolean);
      const formatted = [];
      for (const raw of lines.slice(-maxLines)) {
        try {
          const o = JSON.parse(raw);
          const lvl = String(o.level || 'info').toUpperCase();
          const subj = o.mod_id || o.component || 'FableExt';
          const msg = o.message || o.reason || raw;
          const code = o.code ? ` (${o.code})` : '';
          formatted.push(`[${lvl}] ${subj}: ${msg}${code}`);
        } catch (_) {
          formatted.push(raw);
        }
      }
      return {
        found: true,
        source: jsonlPath,
        text: formatted.length ? formatted.join('\n') : '(fablex.jsonl is empty)',
      };
    }
  } catch (_) {
    // non-fatal
  }

  return {
    found: false,
    source: plainPath,
    text: 'No FableExt runtime log found yet. Launch Fable once to generate FableExtMods/_runtime/logs/fablex.log.',
  };
}

module.exports = {
  diagnosticsFromRuntimeLogs,
  readPlainLogText,
};
