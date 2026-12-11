'use strict';
// Update checks for FableExt mods installed without Vortex's Nexus download (a manual
// archive, or a mod from somewhere else). Vortex's own update check needs a mod's Nexus
// attributes (source "nexus" and modId). A FableExt manifest can declare its Nexus page as
// `nexus_mod_id`; this fills those attributes from it. Mods Vortex installed from Nexus
// already have them, and are left alone. Nothing here touches the network: Vortex's
// update check does that, as it does for every other mod.

const { manifestPathsInStaging } = require('./check');

/** `{ nexusId, version }` from manifest text, or null when it declares no Nexus ID. */
function nexusInfoFromManifestText(text) {
  let m;
  try { m = JSON.parse(text); } catch (_) { return null; }
  if (!m || typeof m !== 'object') return null;
  const id = m.nexus_mod_id;
  if (!Number.isInteger(id) || id < 1) return null;
  return { nexusId: id, version: typeof m.version === 'string' ? m.version : '' };
}

/** The first `nexus_mod_id` declared by a FableExt mod inside a Vortex staging folder. */
function stagingNexusInfo(modDir, fsLike) {
  for (const p of manifestPathsInStaging(modDir, fsLike)) {
    let text = '';
    try { text = fsLike.readFileSync(p, 'utf8'); } catch (_) { continue; }
    const info = nexusInfoFromManifestText(text);
    if (info) return info;
  }
  return null;
}

/**
 * Attributes to set on a Vortex mod so Vortex's update check covers it, or null when
 * nothing should change (the mod already has a Nexus ID, or its manifest declares none).
 */
function nexusAttributesFor(info, attributes) {
  if (!info) return null;
  const a = attributes || {};
  const existing = parseInt(a.modId, 10);
  if (Number.isInteger(existing) && existing > 0) return null;
  const out = { source: 'nexus', modId: info.nexusId };
  if (info.version && !a.version) out.version = info.version;
  return out;
}

module.exports = { nexusInfoFromManifestText, stagingNexusInfo, nexusAttributesFor };
