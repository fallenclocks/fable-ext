'use strict';
// Pure-JS archive layout normalizer for Vortex `context.registerInstaller`.
// Ensures casual downloads (<mod_id>/manifest.json, single wrapper folder, root
// manifest.json, or the FableExt runtime zip with version.dll + FableExtMods/)
// deploy into `<GameRoot>/FableExtMods/...` and `<GameRoot>/version.dll` with
// zero manual file moves.

const path = require('path');
const { isFableGame } = require('./check');

const MODS_FOLDER = 'FableExtMods';
const MOD_ID_RE = /^[a-z0-9][a-z0-9_-]{1,63}$/;
const WINDOWS_RESERVED_RE = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i;
const FRAMEWORK_DIRS = new Set(['_bin', '_config']);

function normalizeRelPath(raw) {
  return String(raw || '')
    .replace(/\\/g, '/')
    .replace(/^\/+/, '')
    .replace(/\/+/g, '/');
}

function isFileEntry(rel) {
  return Boolean(rel) && !rel.endsWith('/');
}

function isSafeRelPath(rel) {
  if (!isFileEntry(rel) || rel.includes('\0') || /^[a-z]:/i.test(rel)) {
    return false;
  }
  const segments = rel.split('/');
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..' || WINDOWS_RESERVED_RE.test(seg)) {
      return false;
    }
  }
  return true;
}

function isValidModId(id) {
  return typeof id === 'string' && MOD_ID_RE.test(id) && !WINDOWS_RESERVED_RE.test(id);
}

function hasFomodConfig(normFiles) {
  return normFiles.some((f) => {
    const low = f.toLowerCase();
    return low === 'fomod/moduleconfig.xml' || low.endsWith('/fomod/moduleconfig.xml');
  });
}

function sanitizeModId(raw) {
  const cleaned = String(raw || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '_')
    .replace(/^[^a-z0-9]+/, '')
    .slice(0, 64);
  if (isValidModId(cleaned)) return cleaned;
  if (cleaned.length === 1) return `${cleaned}0`;
  return 'dropped_mod';
}

function detectSupported(files, gameId) {
  if (!isFableGame(gameId)) return { supported: false, requiredFiles: [] };
  const norm = (Array.isArray(files) ? files : []).map(normalizeRelPath).filter(isSafeRelPath);
  if (!norm.length || hasFomodConfig(norm)) {
    return { supported: false, requiredFiles: [] };
  }
  const hasManifest = norm.some((f) => path.posix.basename(f).toLowerCase() === 'manifest.json');
  const hasFramework = norm.some((f) => {
    const parts = f.toLowerCase().split('/');
    const fextIdx = parts.indexOf('fableextmods');
    if (fextIdx >= 0 && parts[fextIdx + 1] && FRAMEWORK_DIRS.has(parts[fextIdx + 1])) return true;
    return FRAMEWORK_DIRS.has(parts[0]);
  });
  return { supported: hasManifest || hasFramework, requiredFiles: [] };
}

function toCopy(source, destination) {
  return {
    type: 'copy',
    source: source.replace(/\//g, path.sep),
    destination: destination.replace(/\//g, path.sep),
  };
}

// The archive's own path of a manifest.json that is at the top, or directly in its only folder.
function rootManifestPath(files) {
  const entries = (Array.isArray(files) ? files : [])
    .map((orig) => ({ orig: String(orig), norm: normalizeRelPath(orig) }))
    .filter((e) => isSafeRelPath(e.norm));
  const tops = new Set(entries.map((e) => e.norm.split('/')[0]));
  const found = entries.find((e) => e.norm.toLowerCase() === 'manifest.json')
    || (tops.size === 1 && entries.find((e) => /^[^/]+\/manifest\.json$/i.test(e.norm)));
  return found ? found.orig : '';
}

// Plans Vortex copy instructions from normalized archive file list.
// `options.modIdHint` or `options.manifestJsonText` resolves top-level `manifest.json` zips.
function planInstall(files, options = {}) {
  const rawList = Array.isArray(files) ? files : [];
  const entries = rawList
    .map((orig) => ({ orig: String(orig), norm: normalizeRelPath(orig) }))
    .filter((e) => isSafeRelPath(e.norm));

  if (!entries.length) return [];

  // Unwrap a single outer wrapper directory if every file shares `<wrapper>/...`
  // and `<wrapper>` itself is not `FableExtMods`, `_bin`, `_config`, or a `<mod_id>` with `<mod_id>/manifest.json`.
  let prefix = '';
  const topSegments = new Set(entries.map((e) => e.norm.split('/')[0]));
  if (topSegments.size === 1) {
    const only = [...topSegments][0];
    const low = only.toLowerCase();
    const hasDirectManifest = entries.some((e) => e.norm.toLowerCase() === `${low}/manifest.json`);
    if (
      low !== 'fableextmods' &&
      !FRAMEWORK_DIRS.has(low) &&
      // `Swords/manifest.json`: a folder name FableExt cannot use, so the manifest names the mod.
      !(hasDirectManifest && isValidModId(only)) &&
      entries.every((e) => e.norm.includes('/'))
    ) {
      prefix = `${only}/`;
    }
  }

  const stripped = entries
    .map((e) => ({
      orig: e.orig,
      rel: prefix && e.norm.startsWith(prefix) ? e.norm.slice(prefix.length) : e.norm,
    }))
    .filter((e) => isSafeRelPath(e.rel));

  const hasModManifest = stripped.some(
    (e) => path.posix.basename(e.rel).toLowerCase() === 'manifest.json',
  );

  // Case 1: Archive already has `FableExtMods/...` (e.g. FableExt runtime zip or full-root mod archive).
  const hasFableExtRoot = stripped.some((e) => e.rel.toLowerCase().startsWith('fableextmods/'));
  if (hasFableExtRoot) {
    const hasRootVersionDll = !hasModManifest && stripped.some((e) => e.rel.toLowerCase() === 'version.dll');
    const instructions = [];
    for (const e of stripped) {
      const low = e.rel.toLowerCase();
      if (low.startsWith('fableextmods/')) {
        const sub = e.rel.slice('fableextmods/'.length);
        const subTop = sub.split('/')[0].toLowerCase();
        if (!sub || subTop === '_runtime') {
          continue;
        }
        // Mod archives must never overwrite framework runtime binaries or user configs.
        if (hasModManifest && FRAMEWORK_DIRS.has(subTop)) {
          continue;
        }
        instructions.push(toCopy(e.orig, `${MODS_FOLDER}/${sub}`));
      } else if (!hasModManifest && low === 'version.dll') {
        instructions.push(toCopy(e.orig, 'version.dll'));
      } else if (!hasModManifest && low === 'winhttp.dll' && !hasRootVersionDll) {
        // Only install root winhttp.dll when version.dll is NOT also present at root;
        // placing both proxies next to Fable.exe causes double-loading.
        instructions.push(toCopy(e.orig, 'winhttp.dll'));
      } else if (!hasModManifest && low === 'fallback-winhttp/winhttp.dll') {
        // Keep the fallback proxy staged in fallback-winhttp/ so players can switch manually if needed.
        instructions.push(toCopy(e.orig, 'fallback-winhttp/winhttp.dll'));
      }
    }
    return instructions;
  }

  // Case 2: Framework-only archive (`_bin/...`, `_config/...`) without `FableExtMods/` prefix.
  // Never match archives that also ship a mod `manifest.json`.
  const hasFrameworkRoot =
    !hasModManifest &&
    stripped.some((e) => FRAMEWORK_DIRS.has(e.rel.split('/')[0].toLowerCase()));
  if (hasFrameworkRoot) {
    const hasRootVersionDll = stripped.some((e) => e.rel.toLowerCase() === 'version.dll');
    const instructions = [];
    for (const e of stripped) {
      const low = e.rel.toLowerCase();
      if (low === 'version.dll') {
        instructions.push(toCopy(e.orig, 'version.dll'));
      } else if (low === 'winhttp.dll') {
        if (!hasRootVersionDll) {
          instructions.push(toCopy(e.orig, 'winhttp.dll'));
        }
      } else if (low === 'fallback-winhttp/winhttp.dll') {
        instructions.push(toCopy(e.orig, 'fallback-winhttp/winhttp.dll'));
      } else if (!low.startsWith('_runtime/')) {
        instructions.push(toCopy(e.orig, `${MODS_FOLDER}/${e.rel}`));
      }
    }
    return instructions;
  }

  // Case 3: Standard `<mod_id>/manifest.json` at root.
  const modRoots = new Set();
  for (const e of stripped) {
    const parts = e.rel.split('/');
    if (parts.length === 2 && parts[1].toLowerCase() === 'manifest.json' && isValidModId(parts[0])) {
      modRoots.add(parts[0]);
    }
  }
  if (modRoots.size > 0) {
    const instructions = [];
    for (const e of stripped) {
      const top = e.rel.split('/')[0];
      if (modRoots.has(top)) {
        instructions.push(toCopy(e.orig, `${MODS_FOLDER}/${e.rel}`));
      }
    }
    return instructions;
  }

  // Case 4: Casual drop-in zip where `manifest.json` is right at the archive root.
  const rootManifest = stripped.find((e) => e.rel.toLowerCase() === 'manifest.json');
  if (rootManifest) {
    let modId = '';
    if (typeof options.manifestJsonText === 'string' && options.manifestJsonText.trim()) {
      try {
        const parsed = JSON.parse(options.manifestJsonText);
        if (parsed && isValidModId(parsed.mod_id)) {
          modId = parsed.mod_id;
        }
      } catch (_) {
        // fall back to modIdHint
      }
    }
    if (!modId) {
      modId = sanitizeModId(options.modIdHint || 'dropped_mod');
    }
    return stripped.map((e) => toCopy(e.orig, `${MODS_FOLDER}/${modId}/${e.rel}`));
  }

  return [];
}

module.exports = {
  MODS_FOLDER,
  MOD_ID_RE,
  WINDOWS_RESERVED_RE,
  normalizeRelPath,
  isSafeRelPath,
  isValidModId,
  sanitizeModId,
  detectSupported,
  rootManifestPath,
  planInstall,
};
