'use strict';
// Runs the CLI (with a pure-JS fallback to `_runtime/logs/fablex.log` & `fablex.jsonl`
// when `fablex` CLI is not installed). Uses only node core modules so it is testable without Vortex.

const fs = require('fs');
const path = require('path');
const { execFile } = require('child_process');
const check = require('./check');
const doctor = require('./doctor');
const logs = require('./logs');

function runCheck({ modsDir, explicitPath, includeWarnings = true, includeInfo = false, timeoutMs = 15000, env = process.env, exec = execFile }) {
  const isFile = (p) => { try { return fs.statSync(p).isFile(); } catch (_) { return false; } };
  const { found, searched } = check.findBinary({ explicitPath, env }, isFile);
  if (!found) {
    const fallback = modsDir
      ? logs.diagnosticsFromRuntimeLogs({ modsDir, fsLike: fs, includeWarnings, includeInfo })
      : { foundRuntimeLogs: false, diagnostics: [] };
    if (fallback.foundRuntimeLogs) {
      return Promise.resolve({
        problems: [],
        diagnostics: fallback.diagnostics,
        fromRuntimeLogs: true,
      });
    }
    return Promise.resolve({
      problems: [{ severity: 'warning', short: "FableExt CLI ('fablex') not found; using post-launch runtime logs once Fable runs",
        long: `Searched: ${searched.slice(0, 8).join(', ')} ...\nLaunch Fable once so FableExt writes _runtime/logs/fablex.log, or set cliPath / FABLEX_BIN for pre-launch checks. Mod folders are not searched, so a mod cannot substitute its own fablex.exe.` }],
      diagnostics: [],
    });
  }
  const loadOrder = [path.join(modsDir, 'fablex_load_order.json')].find(isFile);
  const args = check.buildArgs(modsDir, loadOrder);
  return new Promise((resolve) => {
    exec(found, args, { timeout: timeoutMs, windowsHide: true, maxBuffer: 16 * 1024 * 1024, encoding: 'utf8' }, (err, stdout, stderr) => {
      if (err && err.killed) {
        return resolve({ problems: [{ severity: 'warning', short: `fablex check timed out after ${Math.round(timeoutMs / 1000)}s`, long: `Command: ${found} ${args.join(' ')}` }], diagnostics: [] });
      }
      if (err && typeof err.code !== 'number') { // spawn failure (ENOENT, EACCES)
        return resolve({ problems: [{ severity: 'warning', short: `Failed to execute fablex CLI: ${err.message}`, long: `Command: ${found} ${args.join(' ')}` }], diagnostics: [] });
      }
      const exitCode = err ? err.code : 0; // fablex exits non-zero when check fails
      const parsed = check.parseReport(stdout, exitCode, stderr);
      if (!parsed.ok) return resolve({ problems: [{ severity: 'warning', ...parsed.problem }], diagnostics: [] });
      const diagnostics = check.filterDiagnostics(parsed.report.diagnostics, { includeWarnings, includeInfo });
      const problems = [];
      if (exitCode !== 0 && !diagnostics.length && parsed.report.diagnostics.length === 0) {
        problems.push({ severity: 'warning', short: `fablex check failed with exit code ${exitCode}`, long: `Stderr: ${parsed.report.stderr.slice(0, 600) || '<empty>'}` });
      }
      resolve({ problems, diagnostics, contentRatings: parsed.report.contentRatings, switchedOff: parsed.report.switchedOff });
    });
  });
}

// Runs `fablex doctor --json` against the game folder. Resolves { report } or { problem }.
function runDoctor({ gameDir, explicitPath, timeoutMs = 30000, env = process.env, exec = execFile }) {
  const isFile = (p) => { try { return fs.statSync(p).isFile(); } catch (_) { return false; } };
  const { found } = check.findBinary({ explicitPath, env }, isFile);
  if (!found) return Promise.resolve({ problem: { short: "FableExt CLI ('fablex') not found; install checks disabled", long: 'Set cliPath in the extension settings file, set FABLEX_BIN, or add fablex to PATH.' } });
  const args = doctor.buildDoctorArgs(gameDir);
  return new Promise((resolve) => {
    exec(found, args, { timeout: timeoutMs, windowsHide: true, maxBuffer: 16 * 1024 * 1024, encoding: 'utf8' }, (err, stdout) => {
      if (err && err.killed) return resolve({ problem: { short: `fablex doctor timed out after ${Math.round(timeoutMs / 1000)}s`, long: `Command: ${found} ${args.join(' ')}` } });
      if (err && typeof err.code !== 'number') return resolve({ problem: { short: `Failed to execute fablex CLI: ${err.message}`, long: `Command: ${found} ${args.join(' ')}` } });
      // fablex doctor exits 1 when a check fails; the JSON is still complete.
      const parsed = doctor.parseDoctor(stdout);
      resolve(parsed.ok ? { report: parsed.report } : { problem: parsed.problem });
    });
  });
}

module.exports = { runCheck, runDoctor };
