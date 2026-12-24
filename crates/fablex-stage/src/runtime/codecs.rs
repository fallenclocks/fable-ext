//! Data codecs and patched-document serializers.

use super::*;
use fablex_scene::ModTrustLevel;

/// Pluggable serializer converting a patched [`DataDocument`] into engine container bytes
/// keyed by target virtual-path extension (`.bxml` today; swap or add retail codecs at launch).
pub trait DataCodec: Send + Sync {
    /// Lowercase file extension without leading dot (for example `"bxml"`).
    fn extension(&self) -> &'static str;

    /// Encodes `doc` into raw container bytes for `vpath`.
    fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String>;
}

pub(super) struct BxmlDataCodec;

impl DataCodec for BxmlDataCodec {
    fn extension(&self) -> &'static str {
        "bxml"
    }

    fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String> {
        fablex_bxml::data_to_bxml_document(doc)
            .and_then(|bxml| bxml.to_bytes())
            .map_err(|e| format!("serialize patched doc '{vpath}' as .bxml: {e}"))
    }
}

pub(super) struct StrDataCodec;

impl DataCodec for StrDataCodec {
    fn extension(&self) -> &'static str {
        "str"
    }

    fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String> {
        fablex_bxml::encode_str_table_utf8(doc)
            .map_err(|e| format!("serialize patched doc '{vpath}' as .str: {e}"))
    }
}

/// Extension-keyed registry of [`DataCodec`] implementations.
pub struct DataCodecRegistry {
    by_ext: BTreeMap<String, Box<dyn DataCodec>>,
}

impl std::fmt::Debug for DataCodecRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataCodecRegistry")
            .field("extensions", &self.by_ext.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Default for DataCodecRegistry {
    fn default() -> Self {
        let mut reg = Self {
            by_ext: BTreeMap::new(),
        };
        reg.register(Box::new(BxmlDataCodec));
        reg.register(Box::new(StrDataCodec));
        reg
    }
}

impl DataCodecRegistry {
    /// Registers a codec under its lowercase extension.
    pub fn register(&mut self, codec: Box<dyn DataCodec>) {
        self.by_ext
            .insert(codec.extension().to_ascii_lowercase(), codec);
    }

    /// Encodes `doc` using the codec matching `vpath`'s extension (falling back to `.bxml`
    /// when no extension is present).
    pub fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String> {
        let ext = vpath
            .as_str()
            .rsplit(['/', '\\'])
            .next()
            .and_then(|leaf| leaf.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()))
            .unwrap_or_else(|| "bxml".to_owned());
        let codec = self.by_ext.get(&ext).ok_or_else(|| {
            format!("no DataCodec registered for patched target '{vpath}' (extension '.{ext}')")
        })?;
        codec.encode(vpath, doc)
    }
}

fn summarize_tiers(m: &ResolvedMod, has_lua: bool) -> String {
    let mut parts = Vec::new();
    let has_t1 = m
        .manifest
        .tiers
        .as_ref()
        .is_some_and(|t| t.assets || !t.patches.is_empty())
        || m.mod_dir.as_deref().is_some_and(|d| {
            d.join("assets").is_dir() || d.join("patches").is_dir() || d.join("content").is_dir()
        });
    let has_t3 = m
        .manifest
        .tiers
        .as_ref()
        .is_some_and(|t| !t.plugins.is_empty());
    if has_t1 {
        parts.push("Data files");
    }
    if has_lua {
        parts.push("Script");
    }
    if has_t3 {
        parts.push("Native plugin");
    }
    if parts.is_empty() {
        "Data files".to_owned()
    } else {
        parts.join(" + ")
    }
}

/// What a mod can reach, in words for players.
fn access_summary(level: ModTrustLevel) -> &'static str {
    match level {
        ModTrustLevel::Sandboxed => "limited access",
        ModTrustLevel::GameMemoryAccess => "can change how the game works",
        ModTrustLevel::Native => fablex_settings_menu::FULL_ACCESS,
    }
}

pub(super) fn build_settings_mod_catalog(
    rt: &StageRuntime,
) -> Vec<crate::settings_menu::ModCatalogEntry> {
    let mut out = Vec::with_capacity(rt.resolved_mods.len() + rt.disabled_mods.len());
    let mut seen = BTreeSet::new();
    let order_pos: BTreeMap<&str, usize> = rt
        .load_order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i + 1))
        .collect();
    for m in &rt.resolved_mods {
        seen.insert(m.mod_id.clone());
        let boot_disabled = rt.disabled_mods.contains(&m.mod_id);
        let has_lua = m
            .manifest
            .tiers
            .as_ref()
            .is_some_and(|t| !t.scripts.is_empty())
            || m.mod_dir
                .as_deref()
                .and_then(fablex_script::default_entry_script)
                .is_some();
        out.push(crate::settings_menu::ModCatalogEntry {
            mod_id: m.mod_id.clone(),
            name: m.manifest.name.clone(),
            version: m.manifest.version.clone(),
            boot_disabled,
            boot_reason: rt.disabled_reasons.get(&m.mod_id).cloned(),
            boot_codes: rt
                .disabled_codes
                .get(&m.mod_id)
                .cloned()
                .unwrap_or_default(),
            has_lua,
            load_order_index: if boot_disabled {
                None
            } else {
                order_pos.get(m.mod_id.as_str()).copied()
            },
            tier_summary: summarize_tiers(m, has_lua),
            trust_level: access_summary(m.manifest.trust_level()).to_owned(),
            conflicts: rt
                .boot_conflicts
                .get(&m.mod_id)
                .cloned()
                .unwrap_or_default(),
        });
    }
    for mod_id in &rt.disabled_mods {
        if !seen.insert(mod_id.clone()) {
            continue;
        }
        let mod_dir = rt.mods_dir.join(mod_id);
        let parsed_mf = fs::read_to_string(mod_dir.join("manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
        let name = parsed_mf
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(mod_id.as_str())
            .to_owned();
        let version = parsed_mf
            .as_ref()
            .and_then(|v| v.get("version"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let has_lua = fablex_script::default_entry_script(&mod_dir).is_some();
        let trust_level = parsed_mf
            .as_ref()
            .and_then(|v| serde_json::from_value::<fablex_scene::ModManifest>(v.clone()).ok())
            .map_or_else(String::new, |mf| {
                access_summary(mf.trust_level()).to_owned()
            });
        out.push(crate::settings_menu::ModCatalogEntry {
            mod_id: mod_id.clone(),
            name,
            version,
            boot_disabled: true,
            boot_reason: rt.disabled_reasons.get(mod_id).cloned(),
            boot_codes: rt.disabled_codes.get(mod_id).cloned().unwrap_or_default(),
            has_lua,
            load_order_index: None,
            tier_summary: if has_lua {
                "Script".to_owned()
            } else {
                "Data files".to_owned()
            },
            trust_level,
            conflicts: rt.boot_conflicts.get(mod_id).cloned().unwrap_or_default(),
        });
    }
    out
}

struct PendingMountLayer {
    mod_id: String,
    vpath: VPath,
    source: OverrideSource,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn materialize_cache_and_vfs(
    mods_dir: &Path,
    patched_docs: &BTreeMap<VPath, DataDocument>,
    patched_originals: &BTreeMap<VPath, Vec<u8>>,
    vfs: &fablex_scene::VfsRegistry,
    load_order: &[String],
    build_identity: &str,
    bridge: &Arc<ForzaTechBridge>,
    tx: &mut TransactionLog,
    notices: Option<&crate::notices::NoticeQueue>,
    strict_format_check: bool,
) -> Result<(), String> {
    let cache_dir = mods_dir.join("_runtime").join("cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("create cache dir: {e}"))?;

    let mut content_cache = crate::content_cache::ContentCache::open_for_boot(&cache_dir);
    let codec_registry = DataCodecRegistry::default();
    // The scene has replaced only the winning authored source. Cache the exact encoded
    // bytes (including container metadata) before the normal breaker and validation pass.
    let mut active_layers: Vec<PendingMountLayer> = vfs
        .active_overrides()
        .into_iter()
        .map(|l| PendingMountLayer {
            mod_id: l.mod_id.clone(),
            vpath: l.vpath.clone(),
            source: l.source.clone(),
        })
        .collect();
    let mut seen_vpaths: BTreeSet<VPath> = active_layers.iter().map(|l| l.vpath.clone()).collect();
    for layer in &mut active_layers {
        let OverrideSource::InMemory {
            bytes,
            spill: fablex_bridge_api::SpillPolicy::Allowed,
        } = &layer.source
        else {
            continue;
        };
        if !patched_docs.contains_key(&layer.vpath) {
            continue;
        }
        let vpath = layer.vpath.as_str();
        let key = crate::content_cache::compute_cache_key(
            crate::content_cache::CachedKind::AuthoredDoc,
            vpath,
            &[(vpath.to_owned(), crate::content_cache::blake3_hex(bytes))],
            load_order,
            env!("CARGO_PKG_VERSION"),
            build_identity,
        );
        let (_, path, _) = content_cache.get_or_build(
            &key,
            vpath,
            crate::content_cache::CachedKind::AuthoredDoc,
            || Ok(bytes.to_vec()),
        )?;
        layer.source = OverrideSource::FilePath(path);
    }

    // Serialize any patched document that does not already have an authored VFS layer via
    // `DataCodecRegistry` (supports `.bxml` and `.str`, plus future retail formats).
    for (vpath, doc) in patched_docs {
        if !seen_vpaths.insert(vpath.clone()) {
            continue;
        }
        // A patched game file was already encoded with its original's container layout.
        let (encoded, kind) = match patched_originals.get(vpath) {
            Some(bytes) => (
                bytes.clone(),
                crate::content_cache::CachedKind::PatchedGameFile,
            ),
            None => (
                codec_registry.encode(vpath, doc)?,
                crate::content_cache::CachedKind::AuthoredDoc,
            ),
        };
        let vpath_str = vpath.as_str();
        let key = crate::content_cache::compute_cache_key(
            kind,
            vpath_str,
            &[(
                vpath_str.to_owned(),
                crate::content_cache::blake3_hex(&encoded),
            )],
            load_order,
            env!("CARGO_PKG_VERSION"),
            build_identity,
        );
        let (_, path, _) =
            content_cache.get_or_build(&key, vpath_str, kind, || Ok(encoded.clone()))?;
        active_layers.push(PendingMountLayer {
            mod_id: "fablex.patch".to_owned(),
            vpath: vpath.clone(),
            source: OverrideSource::FilePath(path),
        });
    }

    let mut mounts = Vec::with_capacity(active_layers.len());

    // Digest all VFS override sources through the metadata-backed memo (warm boot reads
    // file metadata only) and evaluate the F-72 asset breaker before mounting.
    let mut candidates = Vec::with_capacity(active_layers.len());
    let mut layer_digests: Vec<Option<String>> = Vec::with_capacity(active_layers.len());
    for layer in &active_layers {
        let digest = match &layer.source {
            OverrideSource::FilePath(p) => content_cache.memo_mut().digest_file(p).ok(),
            OverrideSource::InMemory { bytes, .. } => Some(crate::content_cache::blake3_hex(bytes)),
        };
        if let Some(ref d) = digest {
            candidates.push(crate::asset_breaker::AssetCandidate {
                mod_id: layer.mod_id.clone(),
                vpath: layer.vpath.as_str().to_owned(),
                digest: d.clone(),
            });
        }
        layer_digests.push(digest);
    }

    let mut strikes = crate::asset_breaker::AssetStrikes::load(mods_dir);
    let ingested = strikes.ingest_crash_reports(mods_dir, &candidates, notices);
    if !ingested.is_empty() || !strikes.files.is_empty() {
        let _ = strikes.save(mods_dir);
    }

    let mut mounted_vfs_layers = 0usize;
    for (layer, digest) in active_layers.iter().zip(layer_digests.iter()) {
        if let Some(d) = digest.as_deref() {
            if let Some(entry) = strikes.is_disabled(layer.vpath.as_str(), d) {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    crashes = entry.consecutive_crashes,
                    "Skipping suspected asset disabled by crash strikes; falling back to game file"
                );
                continue;
            }
        }
        match crate::asset_breaker::validate_override_source_with_policy(
            layer.vpath.as_str(),
            &layer.source,
            strict_format_check,
        ) {
            Ok(forzatech_bridge::vfs::AssetValidation::Valid) => {}
            Ok(forzatech_bridge::vfs::AssetValidation::Warn(note)) => {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    fault = "asset_unverified_format",
                    "{note}"
                );
            }
            Err(reason) => {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    fault = "asset_refused",
                    "{reason}"
                );
                if let Some(q) = notices {
                    q.push(
                        "FX-W431",
                        Some(layer.mod_id.clone()),
                        crate::notices::NoticeSeverity::Warn,
                        format!(
                            "Refused mismatched asset '{}' from mod '{}': {reason}",
                            layer.vpath, layer.mod_id
                        ),
                        0,
                    );
                }
                continue;
            }
        }
        mounts.push((layer.vpath.clone(), layer.source.clone()));
        mounted_vfs_layers += 1;
    }

    let mount_count = mounts.len();
    let handles = bridge
        .mount_virtual_overrides(mounts)
        .map_err(|e| format!("mount {mount_count} overrides: {e}"))?;
    tx.record_bridge_overrides(
        bridge.clone(),
        handles,
        format!("{mount_count} boot overrides"),
    );

    if let Err(err) = content_cache.save() {
        warn!("failed saving content cache index/memo: {err}");
    }

    let manifest_cache = cache_dir.join("cache_index.json");
    let index_json = serde_json::json!({
        "patched_targets": patched_docs.keys().map(|v| v.as_str()).collect::<Vec<_>>(),
        "vfs_layers": mounted_vfs_layers,
        "boot_seq": content_cache.boot_seq(),
    })
    .to_string();
    fs::write(&manifest_cache, index_json)
        .map_err(|e| format!("write cache index {}: {e}", manifest_cache.display()))?;
    tx.record_cache_file(manifest_cache);
    Ok(())
}

pub(super) fn unattributed_asset_error(diag: &fablex_scene::Diagnostic) -> bool {
    diag.code == ErrorCode::FxE203 && diag.mods.is_empty()
}

// Ambiguous codec failures leave the authored file in place. No mod is disabled,
// so the usual per-mod isolation messages cannot explain the missing edits.
pub(super) fn log_asset_failures(
    diagnostics: &[fablex_scene::Diagnostic],
    phase: &str,
    mut log: impl FnMut(&str),
) {
    for diag in diagnostics.iter().filter(|d| unattributed_asset_error(d)) {
        log(&serde_json::json!({
            "code": diag.code.as_str(),
            "level": diag.severity.to_string(),
            "component": "fablex-scene",
            "phase": phase,
            "mods": diag.mods,
            "message": diag.what,
            "why": diag.why,
            "how_to_fix": diag.how_to_fix,
        })
        .to_string());
    }
}

/// Logs the patches that do nothing (`FX-W217`, `FX-W218`) and are not in `logged` yet. Leaving a
/// mod out can add some, because a patch may have changed that mod's file.
pub(super) fn log_patch_warnings(
    diagnostics: &[fablex_scene::Diagnostic],
    logged: &mut BTreeSet<String>,
    mut log: impl FnMut(&str),
) {
    for diag in diagnostics {
        if !matches!(diag.code, ErrorCode::FxW217 | ErrorCode::FxW218)
            || !logged.insert(diag.what.clone())
        {
            continue;
        }
        log(&serde_json::json!({
            "code": diag.code.as_str(),
            "level": diag.severity.to_string(),
            "component": "fablex-scene",
            "message": diag.what,
            "mods": diag.mods,
        })
        .to_string());
    }
}

/// Recomputes patches and VFS layers with `rt.disabled_mods` excluded and swaps the mounts:
/// the new plan is computed first, then the Stage 0 mounts are rolled back and the new ones
/// mounted, keeping the window without overrides as short as possible.
pub(super) fn remount_without_disabled(
    rt: &mut StageRuntime,
    old_tx: TransactionLog,
) -> TransactionLog {
    let opts = SceneCheckOptions {
        excluded_mods: rt.disabled_mods.clone(),
        ..rt.check_opts.clone()
    };
    let isolated = check_with_isolation(&rt.mods_dir, &opts);
    log_asset_failures(&isolated.unattributed_errors, "remount", |line| {
        rt.log(line)
    });
    let mut logged = std::mem::take(&mut rt.patch_warnings);
    log_patch_warnings(&isolated.outcome.report.diagnostics, &mut logged, |line| {
        rt.log(line)
    });
    rt.patch_warnings = logged;
    for extra in &isolated.disabled {
        if rt.disabled_mods.insert(extra.mod_id.clone()) {
            rt.disabled_codes
                .insert(extra.mod_id.clone(), extra.codes.clone());
            rt.disabled_reasons
                .insert(extra.mod_id.clone(), extra.reason.clone());
            rt.log(&mod_disabled_log_line(
                &extra.mod_id,
                &extra.codes,
                &extra.reason,
            ));
        }
    }
    old_tx.undo();
    if rt.boot_cfg.uses_databases() {
        let plans = isolated.outcome.database_plans.clone();
        for event in super::start_databases(&rt.mods_dir, &rt.boot_cfg, plans) {
            rt.log(&super::database_log_line(&event));
        }
    }
    let mut tx = TransactionLog::new();
    let build_key = rt
        .identity
        .info
        .exe_sha256
        .as_deref()
        .unwrap_or(rt.identity.info.exe_version.as_str());
    let line = match materialize_cache_and_vfs(
        &rt.mods_dir,
        &isolated.outcome.patched_documents,
        &isolated.outcome.patched_originals,
        &isolated.outcome.vfs,
        &isolated.outcome.report.load_order,
        build_key,
        &rt.bridge,
        &mut tx,
        Some(&rt.notices),
        rt.boot_cfg.vfs_strict_format_check,
    ) {
        Ok(()) => serde_json::json!({
            "code": "FX-I005",
            "level": "info",
            "component": "fablex-stage",
            "message": "Data patches and VFS files remounted without disabled mods",
            "disabled": rt.disabled_mods,
        }),
        Err(err) => {
            let _ = std::mem::take(&mut tx).rollback(err.clone(), std::iter::empty::<String>());
            serde_json::json!({
                "code": "FX-E407",
                "level": "error",
                "component": "fablex-stage",
                "message": format!("Remount failed; running with no data patches or VFS files: {err}"),
            })
        }
    };
    rt.log(&line.to_string());
    rt.resolved_mods = isolated.outcome.resolved_mods;
    rt.load_order = isolated.outcome.report.load_order;
    tx
}

/// `FX-E407` line for one mod disabled for this session (its dependents get their own line).
pub(super) fn mod_disabled_log_line(mod_id: &str, codes: &[String], reason: &str) -> String {
    serde_json::json!({
        "code": "FX-E407",
        "level": "warn",
        "component": "fablex-stage",
        "message": format!("Mod '{mod_id}' disabled for this session: {reason}"),
        "mod_id": mod_id,
        "disabled": true,
        "cause_codes": codes,
    })
    .to_string()
}

pub(super) fn load_order_if_present(mods_dir: &Path) -> Option<LoadOrderFile> {
    let candidate = mods_dir.join("fablex_load_order.json");
    if candidate.is_file() {
        LoadOrderFile::from_file(&candidate).ok()
    } else {
        None
    }
}

/// The core's own capabilities plus whatever the engine bridge reports live.
pub(super) fn live_capabilities(bridge: &dyn EngineBridge) -> BTreeSet<String> {
    let mut caps = fablex_bridge_api::CapabilitySet::core();
    caps.extend_from(&bridge.capabilities());
    caps.to_set()
}

pub(super) fn domain_availability_map(bridge: &dyn EngineBridge) -> BTreeMap<DomainId, bool> {
    let mut map = BTreeMap::new();
    let rpg = bridge.query_rpg_domain();
    for dom in DomainId::ALL {
        let avail = rpg.is_some_and(|r| r.is_domain_available(dom));
        map.insert(dom, avail);
    }
    map
}

/// `[Character, Ui, Economy, NpcSocial, Combat, World]` availability for the native host.
pub(super) fn domain_availability_array(bridge: &dyn EngineBridge) -> [bool; 6] {
    let map = domain_availability_map(bridge);
    [
        DomainId::Character,
        DomainId::Ui,
        DomainId::Economy,
        DomainId::NpcSocial,
        DomainId::Combat,
        DomainId::World,
    ]
    .map(|d| map.get(&d).copied().unwrap_or(false))
}

pub(super) fn append_runtime_log(mods_dir: &Path, json_line: &str) {
    crate::runtime_log::enqueue_json(mods_dir, json_line);
    warn_if_needed(json_line);
}

pub(super) fn warn_if_needed(json_line: &str) {
    if json_line.contains(FX_E310_CODE) {
        warn!("{json_line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_scene::data_doc::{DataNode, TypedValue};

    #[test]
    fn default_codec_registry_encodes_str_tables() {
        let reg = DataCodecRegistry::default();
        let mut entry = DataNode::new("String");
        entry.attributes.insert(
            "id".to_owned(),
            TypedValue::String("ui.greeting".to_owned()),
        );
        entry
            .attributes
            .insert("text".to_owned(), TypedValue::String("Welcome".to_owned()));
        let mut root = DataNode::new("Strings");
        root.children.push(entry);
        let doc = DataDocument::new(root);

        let vpath = VPath::new("text/en.str").unwrap();
        let bytes = reg.encode(&vpath, &doc).expect("encode .str");
        let decoded = fablex_bxml::decode_str_table_bytes(&bytes).expect("parse FSTR");
        assert_eq!(decoded.root.children.len(), 1);
        assert_eq!(
            decoded.root.children[0].attributes.get("id"),
            Some(&TypedValue::String("ui.greeting".to_owned()))
        );
        assert_eq!(
            decoded.root.children[0].attributes.get("text"),
            Some(&TypedValue::String("Welcome".to_owned()))
        );
    }
}
