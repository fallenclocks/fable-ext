'use strict';
// Pure-JS writer that synchronizes Vortex's enabled mod list + deploy rules into
// `<GameRoot>/FableExtMods/fablex_load_order.json`, conforming strictly to
// `schemas/load_order.schema.json` (`schema_version: 1`, `generated_by: "vortex"`).
//
// FableExt loads mods in deterministic topological order with `fablex_load_order.json`
// breaking ties between independent mods. Keeping this file in sync on `did-deploy`
// guarantees that Vortex's rule/priority order is honored by FableExt at runtime.

const fs = require('fs');
const path = require('path');
const { isValidModId, MODS_FOLDER } = require('./installer');

const LOAD_ORDER_FILE = 'fablex_load_order.json';
const LOAD_ORDER_SCHEMA_VERSION = 1;

function readJsonQuiet(filePath, fsLike = fs) {
  try {
    return JSON.parse(fsLike.readFileSync(filePath, 'utf8'));
  } catch (_) {
    return null;
  }
}

// Extracts all valid FableExt `mod_id`s shipped inside a single Vortex staging directory.
// Handles `<staging>/FableExtMods/<mod_id>/manifest.json`, `<staging>/<mod_id>/manifest.json`,
// and `<staging>/manifest.json`.
function findModIdsInStaging(stagingDir, fsLike = fs) {
  const found = [];
  const seen = new Set();
  const add = (id, realDir) => {
    if (isValidModId(id) && !seen.has(id)) {
      seen.add(id);
      found.push({ modId: id, realPath: realDir });
    }
  };

  if (!stagingDir || !fsLike.existsSync(stagingDir)) return found;

  // 1. Direct root manifest.json
  const direct = readJsonQuiet(path.join(stagingDir, 'manifest.json'), fsLike);
  if (direct && typeof direct.mod_id === 'string') {
    add(direct.mod_id, stagingDir);
  }

  // 2. `<staging>/FableExtMods/<dir>/manifest.json` or `<staging>/<dir>/manifest.json`
  const scanParent = (parentDir) => {
    let entries;
    try {
      entries = fsLike.readdirSync(parentDir, { withFileTypes: true });
    } catch (_) {
      return;
    }
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const ent of entries) {
      if (!ent.isDirectory()) continue;
      const name = ent.name;
      if (name.startsWith('_') || name.startsWith('.') || name.toLowerCase() === 'licenses') {
        continue;
      }
      const modDir = path.join(parentDir, name);
      const mf = readJsonQuiet(path.join(modDir, 'manifest.json'), fsLike);
      if (mf && typeof mf.mod_id === 'string') {
        add(mf.mod_id, modDir);
      } else if (isValidModId(name) && fsLike.existsSync(path.join(modDir, 'manifest.json'))) {
        add(name, modDir);
      }
    }
  };

  const nestedMods = path.join(stagingDir, MODS_FOLDER);
  if (fsLike.existsSync(nestedMods)) {
    scanParent(nestedMods);
  }
  scanParent(stagingDir);
  return found;
}

// Reads existing valid `mod_id` order from `fablex_load_order.json`, if present.
function readExistingLoadOrder(modsDir, fsLike = fs) {
  const parsed = readJsonQuiet(path.join(modsDir, LOAD_ORDER_FILE), fsLike);
  if (!parsed || !Array.isArray(parsed.mods)) return [];
  const entries = parsed.mods
    .filter((m) => m && typeof m === 'object' && isValidModId(m.mod_id))
    .slice()
    .sort((a, b) => (Number(a.priority) || 0) - (Number(b.priority) || 0));
  const out = [];
  const seen = new Set();
  for (const m of entries) {
    if (!seen.has(m.mod_id)) {
      seen.add(m.mod_id);
      out.push(m.mod_id);
    }
  }
  return out;
}

// Scans `<modsDir>/<dir>/manifest.json` to discover all deployed FableExt mod IDs on disk.
function scanDeployedModIds(modsDir, fsLike = fs) {
  const deployed = new Set();
  if (!modsDir || !fsLike.existsSync(modsDir)) return deployed;
  let entries;
  try {
    entries = fsLike.readdirSync(modsDir, { withFileTypes: true });
  } catch (_) {
    return deployed;
  }
  for (const ent of entries) {
    if (!ent.isDirectory()) continue;
    const name = ent.name;
    if (name.startsWith('_') || name.startsWith('.') || name.toLowerCase() === 'licenses') {
      continue;
    }
    const mf = readJsonQuiet(path.join(modsDir, name, 'manifest.json'), fsLike);
    if (mf && isValidModId(mf.mod_id)) {
      deployed.add(mf.mod_id);
    } else if (isValidModId(name) && fsLike.existsSync(path.join(modsDir, name, 'manifest.json'))) {
      deployed.add(name);
    }
  }
  return deployed;
}

function matchVortexModRef(ref, modsById) {
  if (!ref) return null;
  if (typeof ref === 'string' && modsById.has(ref)) return ref;
  if (typeof ref.id === 'string' && modsById.has(ref.id)) return ref.id;
  if (typeof ref.logicalFileName === 'string') {
    for (const [vid, mod] of modsById.entries()) {
      const lfn = mod.attributes && mod.attributes.logicalFileName;
      if (lfn && lfn === ref.logicalFileName) return vid;
    }
  }
  return null;
}

function sanitizeOptionalLabel(raw) {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.replace(/[\x00\r\n]/g, ' ').trim();
  if (!trimmed) return undefined;
  return trimmed.slice(0, 256);
}

function sanitizeOptionalOsPath(raw) {
  if (typeof raw !== 'string') return undefined;
  if (!raw || /[\x00\r\n]/.test(raw) || raw.length > 4096) return undefined;
  return raw;
}

// Computes the deterministic FableExt load-order entry list (`schemas/load_order.schema.json`)
// from Vortex enabled mods, their `rules` (`before`/`after`/`requires`), optional `loadOrder`
// numeric hints, and any existing manual/unmanaged mods present on disk in `modsDir`.
function computeLoadOrderEntries({
  mods = {},
  modState = {},
  stagingPath = '',
  modsDir = '',
  fsLike = fs,
} = {}) {
  const enabledVortexMods = [];
  const disabledFablexIds = new Set();
  const modsById = new Map();

  for (const [vortexId, mod] of Object.entries(mods || {})) {
    if (!mod || !mod.installationPath) continue;
    const stagingDir = stagingPath
      ? path.join(stagingPath, mod.installationPath)
      : mod.installationPath;
    const fablexMods = findModIdsInStaging(stagingDir, fsLike);
    if (!fablexMods.length) continue;

    const state = modState && modState[vortexId];
    if (state && state.enabled === false) {
      for (const fm of fablexMods) disabledFablexIds.add(fm.modId);
      continue;
    }

    const priority =
      typeof (mod.attributes && mod.attributes.loadOrder) === 'number'
        ? mod.attributes.loadOrder
        : typeof (mod.attributes && mod.attributes.installTime) === 'string'
          ? Date.parse(mod.attributes.installTime) || 0
          : 0;
    const sourceModName = sanitizeOptionalLabel(
      (mod.attributes && (mod.attributes.customFileName || mod.attributes.logicalFileName || mod.attributes.name)) ||
        vortexId,
    );
    const rec = {
      vortexId,
      mod,
      fablexMods,
      priority,
      sourceModName,
    };
    enabledVortexMods.push(rec);
    modsById.set(vortexId, mod);
  }

  // Deterministic tie-breaker: priority asc, then first mod_id asc, then vortexId asc.
  enabledVortexMods.sort((a, b) => {
    if (a.priority !== b.priority) return a.priority - b.priority;
    const idCmp = a.fablexMods[0].modId.localeCompare(b.fablexMods[0].modId);
    if (idCmp !== 0) return idCmp;
    return a.vortexId.localeCompare(b.vortexId);
  });

  const indexOf = new Map(enabledVortexMods.map((r, i) => [r.vortexId, i]));
  const edges = new Map(enabledVortexMods.map((r) => [r.vortexId, new Set()]));
  const indegree = new Map(enabledVortexMods.map((r) => [r.vortexId, 0]));

  const addEdge = (from, to) => {
    if (!from || !to || from === to) return;
    if (!edges.has(from) || !edges.has(to)) return;
    if (!edges.get(from).has(to)) {
      edges.get(from).add(to);
      indegree.set(to, indegree.get(to) + 1);
    }
  };

  for (const rec of enabledVortexMods) {
    const rules = Array.isArray(rec.mod.rules) ? rec.mod.rules : [];
    for (const rule of rules) {
      if (!rule || !rule.type) continue;
      const target = matchVortexModRef(rule.reference, modsById);
      if (!target) continue;
      if (rule.type === 'after' || rule.type === 'requires') {
        addEdge(target, rec.vortexId);
      } else if (rule.type === 'before') {
        addEdge(rec.vortexId, target);
      }
    }
  }

  const ready = enabledVortexMods
    .filter((r) => indegree.get(r.vortexId) === 0)
    .map((r) => r.vortexId);
  ready.sort((a, b) => indexOf.get(a) - indexOf.get(b));

  const sortedVortexIds = [];
  while (ready.length > 0) {
    const cur = ready.shift();
    sortedVortexIds.push(cur);
    for (const next of edges.get(cur)) {
      const deg = indegree.get(next) - 1;
      indegree.set(next, deg);
      if (deg === 0) {
        ready.push(next);
        ready.sort((a, b) => indexOf.get(a) - indexOf.get(b));
      }
    }
  }

  if (sortedVortexIds.length < enabledVortexMods.length) {
    const placed = new Set(sortedVortexIds);
    for (const r of enabledVortexMods) {
      if (!placed.has(r.vortexId)) sortedVortexIds.push(r.vortexId);
    }
  }

  const byVortex = new Map(enabledVortexMods.map((r) => [r.vortexId, r]));
  const entries = [];
  const seen = new Set();
  const pushEntry = (modId, enabled, realPath, sourceModName) => {
    if (seen.has(modId)) return;
    seen.add(modId);
    const entry = {
      mod_id: modId,
      enabled,
      priority: entries.length,
    };
    const cleanReal = sanitizeOptionalOsPath(realPath);
    if (cleanReal) entry.real_path = cleanReal;
    const cleanName = sanitizeOptionalLabel(sourceModName);
    if (cleanName) entry.source_mod_name = cleanName;
    entries.push(entry);
  };

  for (const vid of sortedVortexIds) {
    const rec = byVortex.get(vid);
    if (!rec) continue;
    for (const fm of rec.fablexMods) {
      pushEntry(fm.modId, true, fm.realPath, rec.sourceModName);
    }
  }

  // Preserve manual/unmanaged mods already deployed in `modsDir` (keeping prior relative order).
  const deployed = scanDeployedModIds(modsDir, fsLike);
  const existing = readExistingLoadOrder(modsDir, fsLike);
  for (const id of existing) {
    if (deployed.has(id) && !disabledFablexIds.has(id) && !seen.has(id)) {
      pushEntry(id, true, undefined, undefined);
    }
  }
  for (const id of [...deployed].sort()) {
    if (!disabledFablexIds.has(id) && !seen.has(id)) {
      pushEntry(id, true, undefined, undefined);
    }
  }

  return entries;
}

function computeLoadOrder(opts = {}) {
  return computeLoadOrderEntries(opts).map((e) => e.mod_id);
}

// Writes `<modsDir>/fablex_load_order.json` conforming to `schemas/load_order.schema.json`
// atomically via temp-file rename when the effective mod list or metadata changes.
function syncLoadOrder({
  mods = {},
  modState = {},
  stagingPath = '',
  modsDir = '',
  gameRoot = '',
  profile = '',
  now = null,
  fsLike = fs,
} = {}) {
  if (!modsDir) {
    return { written: false, path: '', order: [], document: null };
  }
  const entries = computeLoadOrderEntries({ mods, modState, stagingPath, modsDir, fsLike });
  const order = entries.map((e) => e.mod_id);
  const target = path.join(modsDir, LOAD_ORDER_FILE);

  const cleanProfile = sanitizeOptionalLabel(profile);
  const cleanGameRoot = sanitizeOptionalOsPath(gameRoot);

  const existingDoc = readJsonQuiet(target, fsLike);
  const sameContent =
    existingDoc &&
    existingDoc.schema_version === LOAD_ORDER_SCHEMA_VERSION &&
    existingDoc.generated_by === 'vortex' &&
    existingDoc.profile === cleanProfile &&
    existingDoc.game_root === cleanGameRoot &&
    JSON.stringify(existingDoc.mods) === JSON.stringify(entries);

  if (sameContent) {
    return { written: false, path: target, order, document: existingDoc };
  }

  const document = {
    schema_version: LOAD_ORDER_SCHEMA_VERSION,
    generated_by: 'vortex',
    generated_at: (now instanceof Date ? now : new Date()).toISOString(),
  };
  if (cleanProfile) document.profile = cleanProfile;
  if (cleanGameRoot) document.game_root = cleanGameRoot;
  document.mods = entries;

  const payload = `${JSON.stringify(document, null, 2)}\n`;
  fsLike.mkdirSync(modsDir, { recursive: true });
  const tmp = path.join(modsDir, `${LOAD_ORDER_FILE}.tmp.${process.pid}`);
  fsLike.writeFileSync(tmp, payload, 'utf8');
  fsLike.renameSync(tmp, target);
  return { written: true, path: target, order, document };
}

module.exports = {
  LOAD_ORDER_FILE,
  LOAD_ORDER_SCHEMA_VERSION,
  findModIdsInStaging,
  readExistingLoadOrder,
  scanDeployedModIds,
  computeLoadOrderEntries,
  computeLoadOrder,
  syncLoadOrder,
};
