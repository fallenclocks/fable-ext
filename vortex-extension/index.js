'use strict';
// Vortex entry point. Everything testable lives in lib/; this file only wires
// Vortex APIs (not unit-testable without Vortex).

const fs = require('fs');
const path = require('path');
const { actions, selectors, util } = require('vortex-api');
const check = require('./lib/check');
const doctor = require('./lib/doctor');
const installer = require('./lib/installer');
const loadOrder = require('./lib/load_order');
const logs = require('./lib/logs');
const nexus = require('./lib/nexus');
const { runCheck, runDoctor } = require('./lib/runner');

const MODS_FOLDER = installer.MODS_FOLDER; // same layout as mo2-plugin/game_fable.py
const NOTIF_ID = 'fablex-diagnostics';

function settingsFile() {
  return path.join(util.getVortexPath('userData'), 'fablex-diagnostics.json');
}
function loadSettings() {
  const defaults = { cliPath: '', timeoutSeconds: 15, includeWarnings: true, includeInfo: false };
  try { return { ...defaults, ...JSON.parse(fs.readFileSync(settingsFile(), 'utf8')) }; } catch (_) { return defaults; }
}
function saveSettings(s) {
  try { fs.writeFileSync(settingsFile(), JSON.stringify(s, null, 2)); } catch (_) { /* non-fatal */ }
}

function main(context) {
  let last = { diagnostics: [], problems: [], at: null };

  // Zero-step archive installer: normalizes `<mod_id>/manifest.json`, wrapper folders,
  // root-level `manifest.json`, and the FableExt runtime archive (`version.dll` -> game root,
  // `FableExtMods/...` -> `FableExtMods/...`).
  if (typeof context.registerInstaller === 'function') {
    context.registerInstaller(
      'fablex-mod-installer',
      25,
      (files, gameId) => Promise.resolve(installer.detectSupported(files, gameId)),
      (files, destinationPath, _gameId) => {
        let manifestJsonText = '';
        const rootMf = (files || []).find((f) => installer.normalizeRelPath(f).toLowerCase() === 'manifest.json');
        if (rootMf && destinationPath) {
          try {
            manifestJsonText = fs.readFileSync(path.join(destinationPath, rootMf), 'utf8');
          } catch (_) {
            // fall back to destination folder hint
          }
        }
        const modIdHint = destinationPath ? path.basename(destinationPath, path.extname(destinationPath)) : '';
        const instructions = installer.planInstall(files, { manifestJsonText, modIdHint });
        return Promise.resolve({ instructions });
      },
    );
  }

  const gameInfo = (state) => {
    const gameId = selectors.activeGameId(state);
    if (!check.isFableGame(gameId)) return null;
    const discovery = util.getSafe(state, ['settings', 'gameMode', 'discovered', gameId], undefined);
    if (!discovery || !discovery.path) return null;
    return { gameId, gameDir: discovery.path, modsDir: path.join(discovery.path, MODS_FOLDER) };
  };

  const syncOrderFor = (api) => {
    const state = api.getState();
    const info = gameInfo(state);
    if (!info) return null;
    const mods = util.getSafe(state, ['persistent', 'mods', info.gameId], {});
    const profile = typeof selectors.activeProfile === 'function' ? selectors.activeProfile(state) : null;
    const modState = (profile && profile.modState) || {};
    const stagingPath = typeof selectors.installPathForGame === 'function'
      ? selectors.installPathForGame(state, info.gameId)
      : '';
    return loadOrder.syncLoadOrder({
      mods,
      modState,
      stagingPath,
      modsDir: info.modsDir,
      gameRoot: info.gameDir,
      profile: (profile && (profile.name || profile.id)) || '',
      fsLike: fs,
    });
  };

  const run = async (api) => {
    const info = gameInfo(api.getState());
    if (!info) return null;
    if (!fs.existsSync(info.modsDir)) { last = { diagnostics: [], problems: [], at: new Date() }; return last; }
    const s = loadSettings();
    const res = await runCheck({ modsDir: info.modsDir, gameDir: info.gameDir,
      explicitPath: s.cliPath, includeWarnings: s.includeWarnings, includeInfo: s.includeInfo, timeoutMs: s.timeoutSeconds * 1000 });
    last = { ...res, at: new Date() };
    return last;
  };

  const showDetails = (api) => {
    const text = [check.formatReportText(last.diagnostics, last.contentRatings), ...last.problems.map((p) => `${p.short}\n${p.long}`)].join('\n\n');
    return api.showDialog('info', 'FableExt conflict report', { text }, [{ label: 'Close' }]);
  };

  const notify = (api) => {
    const n = check.notificationFor(last.diagnostics);
    if (!n) { api.dismissNotification(NOTIF_ID); return; }
    api.sendNotification({ id: NOTIF_ID, type: n.type, title: n.title, message: n.message,
      actions: [{ title: 'Details', action: () => showDetails(api) }] });
  };

  // Health check (Vortex "Dashboard > Diagnostics" style test). Runs on game
  // activation and after settings/mod changes; Vortex shows failures with Details.
  context.registerTest('fablex-check', 'gamemode-activated', async () => {
    const res = await run(context.api);
    if (!res) return undefined;
    const failure = check.buildTestResult(res.diagnostics)
      || (res.problems[0] && { severity: 'warning', short: res.problems[0].short, long: res.problems[0].long });
    return failure ? { description: { short: failure.short, long: failure.long }, severity: failure.severity } : undefined;
  });

  // Install checks (proxy DLL, runtime files, game version vs ID table, mod folders, last
  // start's log, crash reports). Shown on the Dashboard like any other Vortex health check.
  const doctorFor = async (api) => {
    const info = gameInfo(api.getState());
    if (!info) return null;
    const s = loadSettings();
    return runDoctor({ gameDir: info.gameDir, explicitPath: s.cliPath, timeoutMs: Math.max(30, s.timeoutSeconds) * 1000 });
  };

  context.registerTest('fablex-doctor', 'gamemode-activated', async () => {
    const res = await doctorFor(context.api);
    if (!res || !res.report) return undefined; // missing CLI is already reported by fablex-check
    const failure = doctor.doctorTestResult(res.report);
    return failure ? { description: { short: failure.short, long: failure.long }, severity: failure.severity } : undefined;
  });

  context.registerAction('mod-icons', 301, 'health', {}, 'Run FableExt doctor', async () => {
    const res = await doctorFor(context.api);
    if (!res) { context.api.sendNotification({ type: 'info', message: 'Select Fable as the active game to run the FableExt doctor.', displayMS: 4000 }); return; }
    const text = res.report ? doctor.formatDoctorText(res.report) : `${res.problem.short}\n${res.problem.long}`;
    context.api.showDialog(res.report && !doctor.problemChecks(res.report).length ? 'info' : 'error', 'FableExt doctor', { text }, [{ label: 'Close' }]);
  }, () => check.isFableGame(selectors.activeGameId(context.api.getState())));

  // Zero-CLI plain-text log viewer in the Mods page toolbar.
  context.registerAction('mod-icons', 302, 'log', {}, 'View FableExt Log', () => {
    const info = gameInfo(context.api.getState());
    if (!info) {
      context.api.sendNotification({ type: 'info', message: 'Select Fable as the active game to view FableExt logs.', displayMS: 4000 });
      return;
    }
    const res = logs.readPlainLogText({ modsDir: info.modsDir, fsLike: fs });
    context.api.showDialog('info', 'FableExt Runtime Log', { text: `${res.source}\n\n${res.text}` }, [{ label: 'Close' }]);
  }, () => check.isFableGame(selectors.activeGameId(context.api.getState())));

  // On-demand load order synchronization into FableExtMods/fablex_load_order.json.
  context.registerAction('mod-icons', 303, 'sort-none', {}, 'Sync FableExt Load Order', () => {
    try {
      const res = syncOrderFor(context.api);
      if (!res) {
        context.api.sendNotification({ type: 'info', message: 'Select Fable as the active game to sync FableExt load order.', displayMS: 4000 });
        return;
      }
      context.api.sendNotification({
        type: 'success',
        message: `Synced FableExt load order (${res.order.length} mod(s))`,
        displayMS: 3000,
      });
    } catch (err) {
      context.api.sendNotification({
        type: 'error',
        message: `Failed to sync FableExt load order: ${err.message || err}`,
        displayMS: 5000,
      });
    }
  }, () => check.isFableGame(selectors.activeGameId(context.api.getState())));

  // On-demand action in the Mods page toolbar.
  context.registerAction('mod-icons', 300, 'refresh', {}, 'Check FableExt conflicts', async () => {
    const res = await run(context.api);
    if (!res) { context.api.sendNotification({ type: 'info', message: 'Select Fable as the active game to run fablex check.', displayMS: 4000 }); return; }
    if (!res.diagnostics.length && !res.problems.length) {
      context.api.sendNotification({ id: NOTIF_ID, type: 'success', message: 'fablex check: no problems', displayMS: 3000 });
      return;
    }
    notify(context.api);
    showDetails(context.api);
  }, () => check.isFableGame(selectors.activeGameId(context.api.getState())));

  // "Content rating" column on the Mods page. Information only: it reads each mod's
  // manifest.json and never hides, sorts out or blocks anything.
  const ratingCache = new Map();
  context.registerTableAttribute('mods', {
    id: 'fablex-content-rating',
    name: 'Content rating',
    description: 'content_rating declared in the FableExt manifest (general or mature)',
    placement: 'table',
    isToggleable: true,
    isDefaultVisible: true,
    isSortable: true,
    edit: {},
    condition: () => check.isFableGame(selectors.activeGameId(context.api.getState())),
    calc: (mod) => {
      if (!mod || !mod.installationPath) return '';
      const state = context.api.getState();
      const gameId = selectors.activeGameId(state);
      if (!check.isFableGame(gameId)) return '';
      const dir = path.join(selectors.installPathForGame(state, gameId), mod.installationPath);
      if (!ratingCache.has(dir)) ratingCache.set(dir, check.stagingContentRating(dir, fs));
      return ratingCache.get(dir);
    },
  });

  // Update checks: give mods installed without Vortex's Nexus download their Nexus ID from
  // the manifest's nexus_mod_id, so Vortex's own update check covers them.
  const fillNexusIds = (api, onlyModId) => {
    const state = api.getState();
    const gameId = selectors.activeGameId(state);
    if (!check.isFableGame(gameId)) return;
    const mods = util.getSafe(state, ['persistent', 'mods', gameId], {});
    const staging = selectors.installPathForGame(state, gameId);
    for (const mod of Object.values(mods)) {
      if (!mod || !mod.installationPath || (onlyModId && mod.id !== onlyModId)) continue;
      const info = nexus.stagingNexusInfo(path.join(staging, mod.installationPath), fs);
      const attrs = nexus.nexusAttributesFor(info, mod.attributes);
      if (attrs) api.store.dispatch(actions.setModAttributes(gameId, mod.id, attrs));
    }
  };

  context.once(() => {
    context.api.events.on('gamemode-activated', () => { try { fillNexusIds(context.api); } catch (_) { /* non-fatal */ } });
    context.api.events.on('did-install-mod', (_gameId, _archiveId, modId) => {
      try { fillNexusIds(context.api, modId); } catch (_) { /* non-fatal */ }
    });
    context.api.events.on('mod-enabled', () => ratingCache.clear());
    context.api.events.on('did-install-mod', () => ratingCache.clear());
    // After every deploy: sync fablex_load_order.json, then re-run checks and notify.
    // did-deploy args: (profileId, newDeployment).
    context.api.onAsync('did-deploy', async () => {
      ratingCache.clear();
      try { syncOrderFor(context.api); } catch (_) { /* non-fatal */ }
      const res = await run(context.api);
      if (res) notify(context.api);
    });
  });

  return true;
}

module.exports = { default: main, saveSettings };
