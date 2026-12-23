//! Co-save transaction lifecycle, pending reconciliation, recovery backups, and load/save hooks.

use fablex_script::mod_config::log_slow_write;

use forzatech_bridge::game_folder::without_redirects;

use super::*;

pub const TOPIC_GAME_SAVING: &str = "fablex.game.saving";
/// Event-bus topic emitted after a save's co-save has been loaded. Payload: `{"save_path": ...,
/// "had_cosave": bool}`.
pub const TOPIC_GAME_LOADED: &str = "fablex.game.loaded";

/// Parses a 64-character hex SHA-256 string into raw bytes, returning `[0; 32]` if absent/invalid.
pub(super) fn parse_hex_sha256(hex: Option<&str>) -> [u8; 32] {
    let Some(s) = hex.map(str::trim) else {
        return [0u8; 32];
    };
    if s.len() != 64 {
        return [0u8; 32];
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let Ok(pair) = std::str::from_utf8(chunk) else {
            return [0u8; 32];
        };
        let Ok(byte) = u8::from_str_radix(pair, 16) else {
            return [0u8; 32];
        };
        out[i] = byte;
    }
    out
}

struct CoSaveHashJob {
    path: PathBuf,
    #[cfg(test)]
    delay: Duration,
    reply: std::sync::mpsc::Sender<Option<SaveHash>>,
}

/// Persistent background worker thread handling save-file SHA-256 hashing so live frame ticks
/// never spawn an OS thread per save or block indefinitely on large retail saves (`#294`, `#342`).
struct CoSaveWorker {
    tx: Mutex<std::sync::mpsc::Sender<CoSaveHashJob>>,
}

impl CoSaveWorker {
    fn global() -> &'static Self {
        static WORKER: OnceLock<CoSaveWorker> = OnceLock::new();
        WORKER.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<CoSaveHashJob>();
            let _ = std::thread::Builder::new()
                .name("fablex-cosave-worker".to_owned())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        #[cfg(test)]
                        std::thread::sleep(job.delay);
                        // Our own read must not count as the game reading a save.
                        let hash = without_redirects(|| hash_file_sha256(&job.path).ok());
                        let _ = job.reply.send(hash);
                    }
                });
            Self { tx: Mutex::new(tx) }
        })
    }

    fn submit_hash(&self, path: PathBuf) -> std::sync::mpsc::Receiver<Option<SaveHash>> {
        #[cfg(test)]
        SAVE_WORK.with_borrow_mut(|work| work.hashes += 1);
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let sent = self
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(CoSaveHashJob {
                path: path.clone(),
                #[cfg(test)]
                delay: HASH_DELAY.get(),
                reply: reply_tx.clone(),
            })
            .is_ok();
        if !sent {
            let _ = reply_tx.send(without_redirects(|| hash_file_sha256(&path).ok()));
        }
        reply_rx
    }
}

/// How long a frame may wait for the hash of a settled save. Small saves are done by then, so
/// their co-save is ready one frame earlier.
fn frame_hash_wait() -> Duration {
    // A busy test machine must not decide in which frame a test sees the co-save.
    #[cfg(test)]
    if HASH_DELAY.get().is_zero() {
        return Duration::from_secs(5);
    }
    Duration::from_millis(5)
}

/// Submits a save-file SHA-256 job to the persistent co-save worker thread without blocking.
pub(super) fn submit_hash_on_worker(path: PathBuf) -> std::sync::mpsc::Receiver<Option<SaveHash>> {
    CoSaveWorker::global().submit_hash(path)
}

/// Computes a save file's SHA-256 digest on the persistent co-save worker thread so large saves
/// never blow the caller's stack or spawn a fresh OS thread per save.
pub(super) fn hash_file_on_worker(path: PathBuf) -> Option<SaveHash> {
    let reply = submit_hash_on_worker(path);
    #[cfg(test)]
    if let Some(during) = DURING_SAVE_HASH.take() {
        let hash = reply.recv().ok().flatten();
        during();
        return hash;
    }
    reply.recv().ok().flatten()
}

/// Derives `<sidecar>.bak.<index>` (for example `slot1.fablex.bak.1`).
pub(super) fn rolling_backup_path(sidecar: &Path, index: usize) -> PathBuf {
    let mut os = sidecar.as_os_str().to_os_string();
    os.push(format!(".bak.{index}"));
    PathBuf::from(os)
}

fn no_cosave_folder(folder: &CoSaveFolder, err: &std::io::Error) -> String {
    let root = folder.root().display();
    format!("Could not create the co-save folder {root}: {err}. Check that it can be written.")
}

/// [`CoSaveFolder::keep_other_playthrough`]. Best effort, like the rolling backups.
fn keep_other_playthrough(folder: &CoSaveFolder, sidecar: &Path, lineage: u128) {
    if let Err(err) = folder.keep_other_playthrough(sidecar, lineage) {
        warn!(
            code = "FX-W060",
            path = %sidecar.display(),
            "Could not keep the co-save of another playthrough: {err}"
        );
    }
}

/// Rotates up to `backup_count` rolling `.fablex.bak.1..N` backups before overwriting a valid
/// `.fablex` sidecar. Best-effort: leaves `sidecar` intact and logs a warning if rotation fails.
pub(super) fn rotate_cosave_backups(sidecar: &Path, backup_count: usize) {
    if backup_count == 0 {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(sidecar) else {
        return;
    };
    if !meta.is_file() || CoSaveStore::read_header_from_file(sidecar).is_err() {
        return;
    }
    let oldest = rolling_backup_path(sidecar, backup_count);
    let _ = fs::remove_file(&oldest);
    for idx in (1..backup_count).rev() {
        let src = rolling_backup_path(sidecar, idx);
        let dst = rolling_backup_path(sidecar, idx + 1);
        if fs::symlink_metadata(&src).is_ok_and(|m| m.is_file()) {
            let _ = fs::rename(&src, &dst);
        }
    }
    let newest = rolling_backup_path(sidecar, 1);
    let _ = fs::remove_file(&newest);
    if fs::hard_link(sidecar, &newest).is_err() {
        if let Err(err) = fs::copy(sidecar, &newest) {
            warn!(
                code = "FX-W060",
                path = %newest.display(),
                "Could not rotate rolling co-save backup: {err}"
            );
        }
    }
}

/// Surfaces a co-save warning or error (`FX-E403`, `FX-W036`, `FX-W060`, `FX-E409`) as a
/// wall-clock overlay notice so players see save-safety alerts immediately in-game. If the
/// overlay does not draw it, the next start shows it ([`crate::player_message`]).
pub(super) fn push_cosave_notice(
    rt: &StageRuntime,
    code: &str,
    mod_id: Option<String>,
    severity: crate::notices::NoticeSeverity,
    message: impl Into<String>,
) {
    let notice = rt.notices.push_with_duration(
        code,
        mod_id,
        severity,
        message,
        rt.frames_ticked,
        Duration::from_secs(10),
    );
    crate::player_message::remember_save_warning(&rt.mods_dir, code, &notice.message);
    rt.undrawn_save_warning.store(notice.id, Ordering::Release);
}

/// Run every tick: once the overlay has drawn the newest save warning, the player knows.
pub(super) fn forget_drawn_save_warnings(rt: &StageRuntime) {
    let undrawn = rt.undrawn_save_warning.load(Ordering::Acquire);
    if undrawn != 0 && rt.notices.last_drawn() >= undrawn {
        rt.undrawn_save_warning.store(0, Ordering::Release);
        crate::player_message::forget_save_warnings(&rt.mods_dir);
    }
}

pub(super) fn file_stat_key(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

pub(super) fn advance_save_generation(rt: &mut StageRuntime) {
    for rec in rt.pending_saves.values_mut() {
        if rec.generation == Some(rt.save_generation) {
            rec.retired_stat = file_stat_key(&rec.save_path);
            // The engine already loaded another world. Only its load path may
            // restore inventory now, even on a return to this very same slot.
            rec.stripped_mod_items.clear();
        }
    }
    rt.recovery_source = None;
    rt.save_generation += 1;
}

// Resolve directory aliases only. A final symlink is never its target's identity.
pub(super) fn resolved_entry(path: &Path) -> std::io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("missing co-save filename"))?;
    Ok(fs::canonicalize(parent)?.join(name))
}

pub(super) fn path_key(path: &Path) -> PathBuf {
    normalized_key(resolved_entry(path).unwrap_or_else(|_| path.to_owned()))
}

pub(super) fn normalized_key(key: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = key.to_str() {
        return PathBuf::from(s.trim_start_matches(r"\\?\").to_lowercase());
    }
    key
}

// Never replace an earlier recovery file, even if it appeared after inspection.
// Co-save writes atomically replace the primary, so an unread hard link also
// survives a cancelled capture without taking the old pair out of service.
pub(super) fn link_backup(path: &Path, backup: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("expected a regular co-save file"));
    }
    #[cfg(test)]
    if FAIL_NEXT_BACKUP_LINK.replace(false) {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(path, backup)
}

/// Fallback when hard links are unavailable (FAT32, exFAT, or cloud-synced folders):
/// copies `path` into a newly created `backup` using `create_new` so an existing recovery
/// file is never overwritten.
pub(super) fn copy_backup_file(path: &Path, backup: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("expected a regular co-save file"));
    }
    let mut src = fs::File::open(path)?;
    let mut dst = fs::File::create_new(backup)?;
    let copied = std::io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all());
    drop(dst);
    if copied.is_err() {
        // This call created the file. A full disk must not leave one more piece at every attempt.
        let _ = fs::remove_file(backup);
    }
    copied
}

/// Keeps `path` under the first free backup name for `extension`, and never replaces an earlier
/// backup. A file with the same content is not kept twice. Returns where the backup is.
fn keep_backup(path: &Path, extension: &str) -> std::io::Result<PathBuf> {
    #[cfg(test)]
    if FAIL_BACKUPS.get() {
        return Err(std::io::Error::other("backup refused by a test"));
    }
    for backup in fablex_sdk::numbered_backup_names(path, extension) {
        match fs::symlink_metadata(&backup) {
            Ok(_) => {
                if fs::read(&backup).is_ok_and(|kept| fs::read(path).is_ok_and(|b| b == kept)) {
                    return Ok(backup);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match link_or_copy_backup(path, &backup) {
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    result => return result.map(|()| backup),
                }
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("the backup names never end")
}

/// Creates a backup via hard link when supported, falling back to an exclusive `create_new`
/// copy when the filesystem rejects links without ever overwriting an existing backup.
pub(super) fn link_or_copy_backup(path: &Path, backup: &Path) -> std::io::Result<()> {
    match link_backup(path, backup) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(err),
        Err(err) => {
            if !matches!(
                fs::symlink_metadata(backup),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            ) {
                return Err(err);
            }
            copy_backup_file(path, backup)
        }
    }
}

/// Keeps a co-save that could not be used before something replaces it, and returns where. `None`
/// when nothing needs to be kept.
pub(super) fn preserve_before_write(
    rt: &mut StageRuntime,
    path: &Path,
) -> Result<Option<PathBuf>, String> {
    let resolved =
        resolved_entry(path).map_err(|e| format!("Cannot identify co-save destination: {e}"))?;
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err("Refusing to replace a non-regular co-save.".into())
        }
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.to_string()),
        _ => {}
    }
    let key = normalized_key(resolved);
    let Some(&extension) = rt.recovery_backups.get(&key) else {
        return Ok(None);
    };
    let result = keep_backup(path, extension).and_then(|backup| {
        if extension == "fablex.corrupt" {
            fs::remove_file(path)?;
        }
        Ok(backup)
    });
    let backup = match result {
        Ok(backup) => backup,
        Err(err) => {
            let message = format!(
                "Could not keep a backup of the co-save '{}': {err}. Write skipped.",
                path.display()
            );
            rt.log(
                &serde_json::json!({
                    "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                    "path": path.to_string_lossy(), "message": message,
                })
                .to_string(),
            );
            push_cosave_notice(
                rt,
                "FX-E403",
                None,
                crate::notices::NoticeSeverity::Error,
                message.clone(),
            );
            return Err(message);
        }
    };
    rt.recovery_backups.remove(&key);
    Ok(Some(backup))
}

/// The names under which a leftover `<slot>.fablex.pending` is kept, in the order they are used:
/// `<slot>.fablex.pending.unread`, then `<slot>.<n>.fablex.pending.unread`.
fn pending_archive_names(pending: &Path) -> impl Iterator<Item = PathBuf> {
    fablex_sdk::numbered_backup_names(&pending.with_extension(""), "fablex.pending.unread")
}

/// Whether the session that wrote `pending` had begun to move it out of the way. Such a snapshot
/// belongs to a save that never happened, so it must not be bound to a later one. The move first
/// links or copies the file and then deletes it, so a stopped one leaves a full or a partial copy.
/// An archived snapshot of another save says nothing about this one.
fn retirement_started(pending: &Path) -> bool {
    pending_archive_names(pending)
        .map_while(|kept| match fs::symlink_metadata(&kept) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some(kept),
        })
        .any(|kept| {
            CoSaveStore::load_from_file(&kept).is_err() || same_pending_bytes(&kept, pending)
        })
}

fn same_pending_bytes(kept: &Path, pending: &Path) -> bool {
    fs::read(kept).is_ok_and(|bytes| verify_pending_bytes(pending, &bytes).is_ok())
}

/// Moves a leftover pending co-save to the first free archive name, where nothing binds it. Never
/// replaces an archived file. A snapshot that is already archived is only removed.
fn archive_pending(pending: &Path) -> std::io::Result<PathBuf> {
    for kept in pending_archive_names(pending) {
        match link_backup(pending, &kept) {
            Ok(()) => {}
            Err(_) if fs::symlink_metadata(&kept).is_ok() => {
                if !same_pending_bytes(&kept, pending) {
                    continue;
                }
            }
            // FAT and some sync folders do not support links.
            Err(_) => copy_pending(pending, &kept)?,
        }
        fs::remove_file(pending)?;
        return Ok(kept);
    }
    unreachable!("the archive names never end")
}

/// Copies the exact bytes, without reserializing them or replacing a backup.
fn copy_pending(pending: &Path, kept: &Path) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut bytes = Vec::new();
    fs::File::open(pending)?
        .take(fablex_sdk::MAX_COSAVE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let mut backup = fs::File::create_new(kept)?;
    // Never unlink by backup name on failure. It might already belong to
    // another writer, and even a partial copy blocks automatic adoption.
    backup.write_all(&bytes)?;
    backup.sync_all()?;
    drop(backup);
    #[cfg(test)]
    if let Some(after_sync) = AFTER_PENDING_SYNC.take() {
        after_sync(kept);
    }
    verify_pending_bytes(kept, &bytes)?;
    verify_pending_bytes(pending, &bytes)
}

/// Clears the way for a new snapshot of a slot. Whatever an earlier write left there can no longer
/// be bound, because the game is about to replace the save that it could belong to.
fn archive_leftover_pending(rt: &StageRuntime, pending: &Path) -> Result<(), String> {
    match archive_pending(pending) {
        Ok(kept) => {
            log_archived_pending(rt, &kept);
            Ok(())
        }
        Err(err) => Err(format!(
            "Could not move the co-save of an interrupted save out of the way: {err}. Move {} to another folder, then save again.",
            pending.display()
        )),
    }
}

fn log_archived_pending(rt: &StageRuntime, kept: &Path) {
    rt.log(
        &serde_json::json!({
            "code": "FX-W060", "level": "warn", "component": "fablex-cosave",
            "message": "An interrupted save left a co-save that belongs to no save. Kept a copy and went on.",
            "path": kept.to_string_lossy(),
        })
        .to_string(),
    );
}

// Reopen the directory entries after syncing: the writer's handle can still
// point to an old file after another process has replaced its name.
pub(super) fn verify_pending_bytes(path: &Path, expected: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, Read};
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != expected.len() as u64 {
        return Err(Error::other(
            "Pending co-save or backup changed during retirement",
        ));
    }
    let mut file = fs::File::open(path)?;
    let mut buffer = [0_u8; 8192];
    for chunk in expected.chunks(buffer.len()) {
        let actual = &mut buffer[..chunk.len()];
        file.read_exact(actual)?;
        if actual != chunk {
            return Err(Error::other("Pending co-save or backup bytes changed"));
        }
    }
    if file.read(&mut buffer[..1])? != 0 {
        return Err(Error::other(
            "Pending co-save or backup grew during retirement",
        ));
    }
    Ok(())
}

/// The files a completion decides about: the game's save and another session's snapshot of it.
#[derive(PartialEq, Eq)]
struct DiskSnapshot {
    save: (u64, std::time::SystemTime),
    pending: (u64, std::time::SystemTime),
    header: CoSaveHeader,
}

impl DiskSnapshot {
    fn look(folder: &CoSaveFolder, save_path: &Path) -> Option<Self> {
        let pending_path = folder.pending_path(save_path);
        Some(Self {
            pending: file_stat_key(&pending_path)?,
            header: CoSaveStore::read_header_from_file(&pending_path).ok()?,
            save: file_stat_key(save_path)?,
        })
    }
}

impl PendingSaveRecord {
    fn from_disk(folder: &CoSaveFolder, save_path: &Path) -> Result<Self, CoSaveError> {
        let pending_path = folder.pending_path(save_path);
        let sidecar_path = folder.cosave_path(save_path);
        let hdr = CoSaveStore::read_header_from_file(&pending_path)?;
        Ok(Self {
            generation: None,
            retired_stat: None,
            pending_header: hdr,
            previous_sidecar: CoSaveStore::read_header_from_file(&sidecar_path).ok(),
            save_path: save_path.to_path_buf(),
            pending_path,
            sidecar_path,
            replaces: hdr.replaces,
            last_stat: None,
            pending_hash: None,
            stripped_mod_items: Vec::new(),
        })
    }

    // The game bytes still match the pre-save hash. Only remove our own
    // validated snapshot. Preserve crash leftovers outside discovery.
    fn discard_unchanged(&self) -> Result<bool, String> {
        if self.generation.is_some()
            && (self.pending_header.version != fablex_sdk::COSAVE_FORMAT_VERSION
                || self.pending_header.save_hash.is_some())
        {
            return Ok(false);
        }
        let (validated, _) = CoSaveStore::load_from_file_with_header(&self.pending_path)
            .map_err(|e| e.to_string())?;
        if validated != self.pending_header || !self.files_match() {
            return Err("Pending co-save or destination changed during discard.".into());
        }
        if self.generation.is_some() {
            fs::remove_file(&self.pending_path).map_err(|e| e.to_string())?;
        } else {
            archive_pending(&self.pending_path).map_err(|e| e.to_string())?;
        }
        Ok(true)
    }

    fn is_live(&self, rt: &StageRuntime) -> bool {
        self.generation == Some(rt.save_generation)
    }

    fn files_match(&self) -> bool {
        self.pending_header.is_pending()
            && fs::symlink_metadata(&self.pending_path).is_ok_and(|meta| meta.is_file())
            && CoSaveStore::read_header_from_file(&self.pending_path).ok()
                == Some(self.pending_header)
            && match CoSaveStore::read_header_from_file(&self.sidecar_path) {
                Ok(header) => Some(header) == self.previous_sidecar,
                Err(CoSaveError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    self.previous_sidecar.is_none()
                }
                Err(_) => false,
            }
    }

    fn can_recover(&self) -> bool {
        if !self.files_match() {
            return false;
        }
        if self.generation.is_none() {
            return !retirement_started(&self.pending_path);
        }
        if self.retired_stat.is_some() && self.retired_stat == file_stat_key(&self.save_path) {
            return true;
        }
        // This is our snapshot, but the slot changed again after the load.
        // Keep the bytes outside boot discovery. Never replace a recovery file.
        let _ = archive_pending(&self.pending_path);
        false
    }

    fn restore_items(&mut self, rt: &mut StageRuntime) {
        let items = std::mem::take(&mut self.stripped_mod_items);
        if items.is_empty() || !self.is_live(rt) {
            return;
        }
        // One outstanding write owns the shared strip. Transfer it until the
        // last live write finishes. Loads drop the old generation's items.
        if let Some(other) = rt
            .pending_saves
            .values_mut()
            .find(|r| r.generation == self.generation)
        {
            other.stripped_mod_items = items;
        } else {
            rt.return_stripped_items(&items);
        }
    }
}

/// Queues every `.fablex.pending` file of an earlier session whose game save still exists, so
/// that the reconciler can bind or discard it at boot.
pub(super) fn discover_pending_cosaves(rt: &mut StageRuntime) {
    let folder = rt.cosave_folder();
    for pending_path in folder.pending() {
        let Some(save_path) = CoSaveFolder::save_of(&pending_path).filter(|save| save.is_file())
        else {
            continue;
        };
        let Ok(record) = PendingSaveRecord::from_disk(&folder, &save_path) else {
            continue;
        };
        let key = path_key(&save_path);
        if !rt.pre_recovery(&record.pending_header) {
            rt.pending_saves.entry(key).or_insert(record);
            continue;
        }
        if !rt.pending_saves.contains_key(&key) {
            record_skipped_save(rt, &save_path, key, hash_file_on_worker(save_path.clone()));
        }
        rt.log(
            &serde_json::json!({
                "code":"FX-W060", "level":"warn", "component":"fablex-cosave",
                "message": RECOVERY_PENDING, "path":pending_path.to_string_lossy(),
            })
            .to_string(),
        );
    }
}

/// Reconciles tracked `.fablex.pending` co-saves whose target game save has settled on disk.
/// When `assume_settled` is `true` (boot reconciliation), binds or discards on the first look;
/// during live ticks it waits for two identical `(len, mtime)` observations and computes the
/// SHA-256 digest off-frame on the persistent [`CoSaveWorker`] thread (bounded to a short slice
/// per frame so large retail saves never stall `Present`).
pub(super) fn reconcile_pending_cosaves_locked(
    rt: &mut StageRuntime,
    assume_settled: bool,
) -> usize {
    if rt.in_recovery() {
        return 0;
    }
    let keys: Vec<PathBuf> = rt.pending_saves.keys().cloned().collect();
    let mut reconciled = 0usize;
    for key in keys {
        let Some(mut rec) = rt.pending_saves.remove(&key) else {
            continue;
        };
        if !rec.pending_path.is_file() {
            rec.restore_items(rt);
            let digest = hash_file_on_worker(rec.save_path.clone());
            // A temporarily unreadable slot still needs a baseline for observer
            // replays. Only a new slot with no files can accept its first write.
            let empty_slot = digest.is_none()
                && rec.replaces.is_none()
                && rec.previous_sidecar.is_none()
                && [&rec.save_path, &rec.sidecar_path, &rec.pending_path]
                    .into_iter()
                    .all(|path| {
                        fs::symlink_metadata(path)
                            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                    });
            if empty_slot {
                rt.finished_saves.insert(key, None);
            } else {
                record_skipped_save(rt, &rec.save_path, key, digest);
            }
            continue;
        }
        let stat = file_stat_key(&rec.save_path);
        let settled = if assume_settled {
            stat.is_some()
        } else {
            match (rec.last_stat, stat) {
                (Some(prev), Some(curr)) if prev == curr => true,
                (_, curr) => {
                    rec.last_stat = curr;
                    rec.pending_hash = None;
                    false
                }
            }
        };
        if !settled {
            rt.pending_saves.insert(key, rec);
            continue;
        }
        // Compute the settled file's SHA-256 on the persistent worker thread without blocking
        // the frame thread indefinitely on large saves (`#294`, `#342`).
        let precomputed_hash: Option<Option<SaveHash>> = if assume_settled {
            rec.pending_hash.take().and_then(|rx| rx.recv().ok())
        } else if let Some(rx) = rec.pending_hash.take() {
            match rx.try_recv() {
                Ok(hash) => Some(hash),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    rec.pending_hash = Some(rx);
                    rt.pending_saves.insert(key, rec);
                    continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            }
        } else {
            let rx = submit_hash_on_worker(rec.save_path.clone());
            match rx.recv_timeout(frame_hash_wait()) {
                Ok(hash) => Some(hash),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    rec.pending_hash = Some(rx);
                    rt.pending_saves.insert(key, rec);
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
            }
        };
        // A before-save capture and a Level 0 capture both still owe their
        // callbacks, whether a notification or the stable poll arrives first.
        if rec.is_live(rt) {
            let save_path = rec.save_path.clone();
            rt.pending_saves.insert(key, rec);
            if game_saved_locked_with_hash(rt, &save_path, precomputed_hash).is_ok() {
                reconciled += 1;
            }
            continue;
        }
        match finish_pending_snapshot_with_hash(rt, rec, precomputed_hash) {
            Ok(true) => reconciled += 1,
            Ok(false) => {}
            Err(e) => {
                rt.log(
                    &serde_json::json!({
                        "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                        "message": e, "path": key.to_string_lossy(),
                    })
                    .to_string(),
                );
                push_cosave_notice(
                    rt,
                    "FX-E403",
                    None,
                    crate::notices::NoticeSeverity::Error,
                    e,
                );
            }
        }
    }
    reconciled
}

/// Complete only the on-disk snapshot. Both idle reconciliation and a late
/// after-save notification must take this path after a change of world.
pub(super) fn finish_pending_snapshot(
    rt: &mut StageRuntime,
    rec: PendingSaveRecord,
) -> Result<bool, String> {
    finish_pending_snapshot_with_hash(rt, rec, None)
}

pub(super) fn finish_pending_snapshot_with_hash(
    rt: &mut StageRuntime,
    rec: PendingSaveRecord,
    precomputed_hash: Option<Option<SaveHash>>,
) -> Result<bool, String> {
    let now_hash = precomputed_hash.unwrap_or_else(|| hash_file_on_worker(rec.save_path.clone()));
    let key = path_key(&rec.save_path);
    if rec.generation.is_none() && rt.pre_recovery(&rec.pending_header) {
        record_skipped_save(rt, &rec.save_path, key, now_hash);
        return Err(RECOVERY_PENDING.into());
    }
    debug_assert!(rec.stripped_mod_items.is_empty());
    let outcome = pairing::finalize(rec.replaces, now_hash);
    if outcome == Finalize::Wait {
        rt.pending_saves.insert(key, rec);
        return Ok(false);
    }
    // A rejected snapshot may be archived before the observer replays its
    // write. Keep the exact game path and digest independently of the files.
    let result = resolve_settled_snapshot(rt, &rec, outcome);
    if matches!(outcome, Finalize::Bind(_)) && matches!(result, Ok(true)) {
        rt.finished_saves.insert(key, now_hash);
    } else {
        record_skipped_save(rt, &rec.save_path, key, now_hash);
    }
    result
}

pub(super) fn resolve_settled_snapshot(
    rt: &mut StageRuntime,
    rec: &PendingSaveRecord,
    outcome: Finalize,
) -> Result<bool, String> {
    if rec.generation.is_none() && retirement_started(&rec.pending_path) {
        archive_leftover_pending(rt, &rec.pending_path)?;
        return Ok(false);
    }
    if !rec.can_recover() {
        return Err("Pending co-save, game save or destination changed. Skipped binding.".into());
    }
    if let Finalize::Bind(hash) = outcome {
        if rec.generation.is_none() {
            let (decision, _) = decide_pairing(
                rt,
                &rec.save_path,
                hash,
                rec.previous_sidecar,
                Some(&rec.pending_path),
            );
            if decision != Pairing::AdoptPending {
                // Left in place, it could be bound to a later save of this slot. A damaged
                // destination is different: once the player repairs it, the snapshot can fit.
                if !rt
                    .recovery_backups
                    .contains_key(&path_key(&rec.sidecar_path))
                {
                    archive_leftover_pending(rt, &rec.pending_path)?;
                }
                return Ok(false);
            }
        }
        if rec.generation.is_none() {
            protect_recovery_sidecar(rt, &rec.save_path, &rec.sidecar_path)?;
        }
        bind_preserved(rt, rec, hash)?;
        rt.log(
            &serde_json::json!({
                "code": "FX-I030", "level": "info", "component": "fablex-cosave",
                "message": "Pending co-save bound by reconciler",
                "path": rec.sidecar_path.to_string_lossy(),
            })
            .to_string(),
        );
    } else {
        return rec.discard_unchanged();
    }
    Ok(true)
}

/// Runs one reconciliation pass over pending `.fablex.pending` co-saves (returns count bound or
/// discarded).
pub fn reconcile_pending_cosaves() -> usize {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return 0;
    };
    if crate::lifecycle::has_queued_load() {
        return 0;
    }
    reconcile_pending_cosaves_locked(rt, true)
}

pub(super) const RECOVERY_SKIP: &str =
    "Co-save skipped in no_mods recovery. Use a separate game save slot.";
pub(super) const RECOVERY_PENDING: &str = "Pending co-save may predate no_mods recovery. Back up the slot and move its .fablex.pending file aside before saving again.";

// A new capture must not silently overwrite an interrupted snapshot that recovery
// made ambiguous. Never apply the cutoff to our own in-memory captures.
pub(super) fn check_recovery_pending(rt: &StageRuntime, path: &Path) -> Result<(), String> {
    if rt.recovery_boundary.is_some() {
        match CoSaveStore::read_header_from_file(path) {
            Ok(header) if !rt.pre_recovery(&header) => {}
            Err(CoSaveError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(RECOVERY_PENDING.into()),
        }
    }
    Ok(())
}

// A normal boot may save before its first load, or save over another slot.
// Preserve the original unless this world actually restored that exact store.
// Both writers replace files atomically, so a hard link retains the old bytes.
pub(super) fn protect_recovery_sidecar(
    rt: &StageRuntime,
    save_path: &Path,
    path: &Path,
) -> Result<(), String> {
    if rt.recovery_boundary.is_none() {
        return Ok(());
    }
    let header = match CoSaveStore::read_header_from_file(path) {
        Ok(header) => header,
        Err(CoSaveError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(())
        }
        Err(err) => {
            return Err(format!(
                "Cannot verify the original co-save: {err}. Back it up and use a separate slot."
            ))
        }
    };
    if !rt.pre_recovery(&header)
        || rt
            .recovery_source
            .as_ref()
            .is_some_and(|(slot, restored)| *restored == header && *slot == path_key(save_path))
    {
        return Ok(());
    }
    let backup = path.with_extension(format!(
        "recovery-{:08x}-{:08x}.fablex.unread",
        header.header_crc32, header.body_crc32
    ));
    match link_or_copy_backup(path, &backup) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists
            && fs::symlink_metadata(&backup).is_ok_and(|m| m.is_file())
            && hash_file_sha256(path).ok().is_some_and(|hash| hash_file_sha256(&backup).ok() == Some(hash)) => Ok(()),
        Err(err) => Err(format!("Could not preserve the pre-recovery co-save at {}: {err}. Keep both files and use a different slot.", backup.display())),
    }
}

/// Step 1 of the two-step save protocol (Rule 4): called *before* the game writes `save_path`.
///
/// Writes the current in-memory co-save to `<save>.fablex.pending` with no save hash and with
/// `replaces` set to the SHA-256 of any save already in that slot. Runs **no Lua scripts**, so
/// it is safe on whichever thread the game initiates saving from.
/// Returns an error without creating a snapshot during no-mods recovery.
pub fn notify_game_saving(save_path: &Path) -> Result<PathBuf, String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-saving");
    }
    if rt.in_recovery() {
        return Err(RECOVERY_SKIP.into());
    }
    // Draining a load could invoke Lua on the save thread. Wait for the
    // frame thread to establish the active world instead of capturing stale data.
    let result = if crate::lifecycle::has_queued_load() {
        Err("Cannot capture a save while a load is queued. Wait for the next frame.".into())
    } else {
        game_saving_locked(rt, save_path)
    };
    if result.is_err() {
        reject_capture(rt, save_path, RejectionState::Direct);
    }
    result
}

pub(super) fn reject_capture(rt: &mut StageRuntime, path: &Path, state: RejectionState) {
    let slot = path_key(path);
    // A failed replacement must never cancel an earlier trusted snapshot.
    if !rt
        .pending_saves
        .get(&path_key(path))
        .is_some_and(|rec| rec.generation.is_some() && path_key(&rec.save_path) == slot)
    {
        rt.rejected_captures.insert(
            slot,
            RejectedCapture {
                generation: rt.save_generation,
                state,
            },
        );
    }
}

// Keep the exact game-path receipt even after a readable completion. A
// replay through the observer cannot be recognized by the sidecar hash:
// that file still contains the previous successful save.
pub(super) fn rejected_generation(
    rt: &StageRuntime,
    path: &Path,
    hash: Option<SaveHash>,
) -> Option<u64> {
    if rt.rejected_captures.is_empty() {
        return None;
    }
    let rejection = rt.rejected_captures.get(&path_key(path))?;
    match (&rejection.state, hash) {
        (RejectionState::Settled(previous), Some(current)) if *previous != current => None,
        _ => Some(rejection.generation),
    }
}

// Keep the shared destination receipt for disk recovery. The exact slot
// needs its own baseline because a failed write may have changed the bytes.
pub(super) fn record_skipped_save(
    rt: &mut StageRuntime,
    path: &Path,
    key: PathBuf,
    hash: Option<SaveHash>,
) {
    let slot = path_key(path);
    let state = if let Some(digest) = hash {
        rt.finished_saves.insert(key, hash);
        RejectionState::Settled(digest)
    } else {
        rt.finished_saves.entry(key).or_insert(None);
        if rt
            .rejected_captures
            .get(&slot)
            .is_some_and(|r| matches!(r.state, RejectionState::Direct))
        {
            return;
        }
        RejectionState::Observer(None)
    };
    let generation = rejected_generation(rt, path, hash).unwrap_or(rt.save_generation);
    rt.rejected_captures
        .insert(slot, RejectedCapture { generation, state });
}

pub(super) fn game_saving_locked(
    rt: &mut StageRuntime,
    save_path: &Path,
) -> Result<PathBuf, String> {
    let replaces = if save_path.is_file() {
        hash_file_on_worker(save_path.to_path_buf())
    } else {
        None
    };
    game_saving_locked_with_replaces(rt, save_path, replaces)
}

pub(super) fn game_saving_locked_with_replaces(
    rt: &mut StageRuntime,
    save_path: &Path,
    replaces: Option<SaveHash>,
) -> Result<PathBuf, String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    if rt.awaiting_save_path {
        return Err(paused_save_error(rt));
    }
    if rt.inventory_untrusted {
        return Err("Co-save writes paused until inventory is successfully reloaded.".into());
    }
    let folder = rt.cosave_folder();
    let sidecar = folder.cosave_path(save_path);
    let pending_path = folder.pending_path(save_path);
    let game_build = parse_hex_sha256(rt.identity.info.exe_sha256.as_deref());
    let now_ms = unix_now_ms();
    let key = path_key(save_path);
    // Only a second capture of our own unchanged live transaction can replace a snapshot.
    match fs::symlink_metadata(&pending_path) {
        Ok(meta)
            if meta.is_file()
                && rt.pending_saves.get(&key).is_some_and(|rec| {
                    rec.is_live(rt)
                        && rec.files_match()
                        && CoSaveStore::load_from_file(&pending_path).is_ok()
                }) => {}
        Ok(_) => archive_leftover_pending(rt, &pending_path)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    // Do this before a discoverable snapshot or an inventory strip exists.
    folder
        .prepare(save_path)
        .map_err(|e| no_cosave_folder(&folder, &e))?;
    protect_recovery_sidecar(rt, save_path, &sidecar)?;
    preserve_before_write(rt, &sidecar)?;
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    let already_stripped = rt
        .pending_saves
        .values()
        .any(|r| r.is_live(rt) && !r.stripped_mod_items.is_empty());
    let previous_sidecar = CoSaveStore::read_header_from_file(&sidecar).ok();
    // Never hold the store lock across a bridge call. Overlapping captures share
    // the first strip until the last outstanding write completes.
    let capture = if let Some(persistence) = rt.persistence().filter(|_| !already_stripped) {
        match persistence.strip_mod_content() {
            Ok(items) => Some(items),
            Err(error) => return Err(rt.inventory_error(error)),
        }
    } else {
        None
    };
    let snapshot = {
        let mut store = live.cosave.lock().unwrap_or_else(|e| e.into_inner());
        // Even a late bridge must strip and return its live items around the
        // engine write. Do not replace or add rows until a load has restored it.
        if let Some(items) = capture.as_ref().filter(|_| !rt.defer_inventory_capture) {
            let active = rt.active_save_mods().map(|m| m.mod_id.clone()).collect();
            fablex_bridge_api::content::merge_isolated_items(
                &mut store,
                &active,
                &rt.unrestored_items,
                items,
            );
        }
        store.ensure_lineage();
        let mut snap = store.clone();
        let next_cp = snap
            .checkpoint()
            .saturating_add(1)
            .max(snap.save_counter().saturating_add(1));
        snap.set_checkpoint(next_cp);
        snap.set_written_unix_ms(now_ms);
        snap.set_replaces(replaces);
        snap.set_game_build(game_build);
        snap.set_pending(true);
        snap
    };
    let stripped_mod_items = capture.unwrap_or_default();
    let write_started = Instant::now();
    let pending_header = match snapshot
        .save_to_file(&pending_path)
        .and_then(|()| CoSaveStore::read_header_from_file(&pending_path))
    {
        Ok(header) => header,
        Err(e) => {
            rt.return_stripped_items(&stripped_mod_items);
            return Err(e.to_string());
        }
    };
    log_slow_write("co-save", &pending_path, write_started.elapsed());
    // A second capture of the same slot supersedes the first only after
    // successfully writing the replacement snapshot.
    let stripped_mod_items = rt
        .pending_saves
        .remove(&key)
        .filter(|r| r.is_live(rt) && !r.stripped_mod_items.is_empty())
        .map_or(stripped_mod_items, |r| r.stripped_mod_items);
    rt.finished_saves.remove(&key);
    rt.rejected_captures.remove(&path_key(save_path));
    rt.pending_saves.insert(
        key,
        PendingSaveRecord {
            generation: Some(rt.save_generation),
            retired_stat: None,
            pending_header,
            previous_sidecar,
            save_path: save_path.to_path_buf(),
            pending_path: pending_path.clone(),
            sidecar_path: sidecar,
            replaces,
            last_stat: None,
            pending_hash: None,
            stripped_mod_items,
        },
    );
    Ok(pending_path)
}

/// The game wrote `save_path`: step 2 of the two-step save protocol.
///
/// If a before-save `.fablex.pending` snapshot exists and the save file on disk did not change
/// (cancelled or failed save), discards `.pending` and preserves the previous pair. Otherwise
/// runs Lua `on_save` / `HookPoint::SaveWrite` / `fablex.game.saving`, hashes `save_path` on a
/// worker thread, and atomically writes the bound v3 `<save>.fablex` sidecar.
///
/// Called by the game's save hook once the address library locates it, and by
/// `fablex_notify_game_saved`.
/// Returns an error without writing a co-save during no-mods recovery.
pub fn notify_game_saved(save_path: &Path) -> Result<PathBuf, String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-saved");
    }
    if rt.in_recovery() {
        return Err(RECOVERY_SKIP.into());
    }
    if crate::lifecycle::has_queued_load() {
        apply_lifecycle_events_locked(rt);
    } else {
        capture_level0_writes(rt, false);
    }
    game_saved_locked(rt, save_path)
}

pub(super) fn game_saved_locked(
    rt: &mut StageRuntime,
    save_path: &Path,
) -> Result<PathBuf, String> {
    game_saved_locked_with_hash(rt, save_path, None)
}

pub(super) fn game_saved_locked_with_hash(
    rt: &mut StageRuntime,
    save_path: &Path,
    precomputed_hash: Option<Option<SaveHash>>,
) -> Result<PathBuf, String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    let folder = rt.cosave_folder();
    let sidecar = folder.cosave_path(save_path);
    let pending_path = folder.pending_path(save_path);
    let key = path_key(save_path);
    let pending_record = match rt.pending_saves.remove(&key) {
        Some(rec) if !rec.is_live(rt) => {
            finish_pending_snapshot_with_hash(rt, rec, precomputed_hash)?;
            return Ok(sidecar);
        }
        Some(mut rec) => {
            rec.restore_items(rt);
            Some(rec)
        }
        None => None,
    };

    // A snapshot of another session may be waiting on disk. Look at it and at the save before
    // the hash, so the hash can still count if neither changed meanwhile.
    let disk_snapshot = if pending_record.is_none() && precomputed_hash.is_none() {
        DiskSnapshot::look(&folder, save_path)
    } else {
        None
    };

    // Hash the game's save file on the persistent worker thread before deciding whether to bind,
    // discard, or wait (Rule 4 / `pairing::finalize`).
    let now_hash = match precomputed_hash {
        Some(h) => h,
        None if save_path.is_file() => hash_file_on_worker(save_path.to_path_buf()),
        None => None,
    };
    let rejected = if pending_record.is_none() {
        rejected_generation(rt, save_path, now_hash)
    } else {
        None
    };
    if rt.awaiting_save_path {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err(paused_save_error(rt));
    }
    // Even a rejected completion belongs to this world. Remember its bytes
    // before checking duplicate receipts so it can never save a later world.
    // A successful capture remains valid if returning its items failed.
    if pending_record.is_none() && rt.inventory_untrusted {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err("Co-save writes paused until inventory is successfully reloaded.".into());
    }
    if pending_record.is_none() {
        // Archiving a rejected file must not turn a retry into a live save
        // for a different world. A new capture or changed digest can proceed.
        if let Err(err) = check_recovery_pending(rt, &pending_path) {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(err);
        }
        // Only now are the rejected write's bytes known. A prior digest
        // alone could let the first delayed completion save the wrong world.
        // Untracked pending files still follow disk recovery below.
        if let Some(generation) = rejected.filter(|_| !pending_path.is_file()) {
            record_skipped_save(rt, save_path, key, now_hash);
            if generation == rt.save_generation {
                return Err(
                    "Co-save capture failed. Skipped completion without a snapshot.".into(),
                );
            }
            return Ok(sidecar);
        }
        match fs::symlink_metadata(&pending_path) {
            Ok(meta) if meta.is_file() => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => {
                record_skipped_save(rt, save_path, key, now_hash);
                return Err(
                    "Cannot safely inspect pending co-save. Left both files untouched.".into(),
                );
            }
        }
        if let Some(hash) = rt.finished_saves.get(&key) {
            if *hash == now_hash || now_hash.is_none() {
                return Ok(sidecar);
            }
            if pending_path.is_file() {
                record_skipped_save(rt, save_path, key, now_hash);
                return Err(
                    "Unresolved pending co-save from a different write. Left both files untouched."
                        .into(),
                );
            }
        }
    }
    // An untracked pending file came from another session, never from this VM.
    if pending_record.is_none() && pending_path.is_file() {
        let record = PendingSaveRecord::from_disk(&folder, save_path).map_err(|e| {
            record_skipped_save(rt, save_path, key.clone(), now_hash);
            e.to_string()
        })?;
        // This snapshot may have appeared or changed during the first hash, and so may the
        // save. Only a digest obtained after reading the header can authorize binding.
        let still_valid = disk_snapshot.is_some_and(|seen| {
            now_hash.is_some() && DiskSnapshot::look(&folder, save_path).as_ref() == Some(&seen)
        });
        finish_pending_snapshot_with_hash(rt, record, still_valid.then_some(now_hash))?;
        return Ok(sidecar);
    }
    if pending_record.is_none() {
        if let Err(err) = protect_recovery_sidecar(rt, save_path, &sidecar) {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(err);
        }
    }
    let replaces = pending_record.as_ref().and_then(|r| r.replaces);
    let bound_hash = if let Some(rec) = pending_record {
        // The live path can remove the pending file on either discard or bind.
        // Refuse both before running callbacks if another writer changed either file.
        if !rec.files_match() {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(
                "Pending co-save or destination changed. Left both files untouched.".into(),
            );
        }
        match pairing::finalize(replaces, now_hash) {
            Finalize::Discard => {
                rt.finished_saves.insert(key, now_hash);
                let _ = fs::remove_file(&pending_path);
                rt.log(
                    &serde_json::json!({
                        "code": "FX-I030",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": "Save did not change; pending co-save discarded and previous pair kept",
                        "path": sidecar.to_string_lossy(),
                    })
                    .to_string(),
                );
                return Ok(sidecar);
            }
            Finalize::Wait => {
                rt.pending_saves.insert(key, rec);
                return Ok(sidecar);
            }
            Finalize::Bind(h) => Some(h),
        }
    } else {
        now_hash
    };

    let ready = folder
        .prepare(save_path)
        .map_err(|e| no_cosave_folder(&folder, &e))
        .and_then(|()| preserve_before_write(rt, &sidecar));
    if let Err(err) = ready {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err(err);
    }
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    live.native_plugins.bind_current_thread();
    let payload = serde_json::json!({ "save_path": save_path.to_string_lossy() });
    let mut save_ctx = HookContext::new(HookPoint::SaveWrite);
    save_ctx.data.insert(
        "save_path".to_owned(),
        fablex_bridge_api::HookValue::String(save_path.to_string_lossy().into_owned()),
    );
    live.script_host
        .dispatch_hook(&HookPoint::SaveWrite, &mut save_ctx);
    rt.bridge.dispatch_hook(HookPoint::SaveWrite, &mut save_ctx);
    let _ = live.script_host.dispatch_lifecycle_global("on_save", None);
    let _ = live
        .script_host
        .event_bus()
        .emit(TOPIC_GAME_SAVING, &payload);

    // Save-time cleanup: drop per-actor data of actors known to be gone (only when the
    // bridge can list live actors) and park data of absent or schema-downgraded mods.
    let active_schemas: BTreeMap<String, u32> = rt
        .active_save_mods()
        .map(|m| {
            (
                m.mod_id.clone(),
                m.manifest.cosave.map_or(1, |c| c.schema.max(1)),
            )
        })
        .collect();
    let active = active_schemas.keys().cloned().collect();
    let live_actors: Option<BTreeSet<u64>> = rt
        .bridge
        .live_actor_ids()
        .map(|ids| ids.into_iter().map(|id| id.raw()).collect());
    let game_build = parse_hex_sha256(rt.identity.info.exe_sha256.as_deref());
    let now_ms = unix_now_ms();
    let (sweep, result) = {
        let mut store = live.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let protected = rt.protected_save_mods(&active, &store);
        let sweep = store.prepare_for_save_with_protected_mods(
            &active,
            &protected,
            live_actors.as_ref(),
            SaveSweepPolicy {
                parked_bytes_max: rt.boot_cfg.cosave_parked_bytes_max,
                orphan_keep_saves: rt.boot_cfg.cosave_orphan_keep_saves_override,
            },
        );
        // Record declared `cosave.schema` version for every active mod holding data or a ledger row.
        let with_data = store.mods_with_data();
        let save_site = fablex_bridge_api::breadcrumbs::intern_site("cosave.save");
        let cur_frame = fablex_bridge_api::breadcrumbs::current_frame();
        for (mod_id, schema_ver) in &active_schemas {
            if with_data.contains(mod_id) || store.mod_schema_version(mod_id).is_some() {
                let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                    fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: fablex_bridge_api::breadcrumbs::mod_index(mod_id),
                        site: save_site,
                        frame: cur_frame,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: u64::from(*schema_ver),
                    },
                );
                let _ = store.set_mod_schema_version(mod_id, *schema_ver);
            }
        }
        store.ensure_lineage();
        store.set_written_unix_ms(now_ms);
        store.set_replaces(replaces);
        store.set_game_build(game_build);
        store.set_pending(false);
        store.set_save_hash(bound_hash);
        // Engine numbers of the new items this save may hold, so another machine (or a
        // rebuilt ledger) maps them back to the same items on load.
        if let Some(ledger) = &rt.content_ledger {
            let mut rows = store.content_ids();
            rows.extend(
                ledger.rows_for(
                    rt.content
                        .iter()
                        .filter(|r| rt.content.is_created(&r.id))
                        .map(|r| r.id.as_str()),
                ),
            );
            store.set_content_ids(&rows);
        }
        let write_started = Instant::now();
        keep_other_playthrough(&folder, &sidecar, store.lineage());
        rotate_cosave_backups(&sidecar, rt.boot_cfg.cosave_backup_count);
        let save_res = store.save_to_file(&sidecar);
        log_slow_write("co-save", &sidecar, write_started.elapsed());
        if save_res.is_ok() {
            store.clear_journal();
        }
        (sweep, save_res)
    };
    if result.is_ok() {
        let _ = fs::remove_file(&pending_path);
        live.script_host
            .set_cosave_pairing(if bound_hash.is_some() {
                PairingState::Paired
            } else {
                PairingState::Fresh
            });
    }
    let mut sweep_lines = Vec::new();
    if sweep.dropped_actor_entries > 0 {
        sweep_lines.push(serde_json::json!({
            "code": "FX-I032",
            "level": "info",
            "component": "fablex-cosave",
            "message": format!(
                "Dropped per-actor co-save data of {} actor(s) no longer in the world ({} entries)",
                sweep.dropped_actors, sweep.dropped_actor_entries
            ),
        }));
    }
    for (mod_id, entries) in &sweep.dropped_orphan_mods {
        sweep_lines.push(serde_json::json!({
            "code": "FX-I033",
            "level": "info",
            "component": "fablex-cosave",
            "mod_id": mod_id,
            "message": format!(
                "Dropped co-save data of uninstalled mod '{mod_id}' ({entries} entries) after {} saves without it",
                rt.boot_cfg.cosave_orphan_keep_saves
            ),
        }));
    }
    for (mod_id, evicted) in &sweep.evicted_parked_mods {
        sweep_lines.push(serde_json::json!({
            "code": "FX-W037",
            "level": "warn",
            "component": "fablex-cosave",
            "mod_id": mod_id,
            "entries": evicted.entries,
            "bytes": evicted.bytes,
            "parked_bytes_max": rt.boot_cfg.cosave_parked_bytes_max,
            "message": format!(
                "Evicted parked co-save data of uninstalled mod '{mod_id}' ({} entries, {} bytes) because parked data exceeded [cosave] parked_bytes_max ({} bytes)",
                evicted.entries, evicted.bytes, rt.boot_cfg.cosave_parked_bytes_max
            ),
        }));
    }
    for line in sweep_lines {
        rt.log(&line.to_string());
    }
    let line = match &result {
        Ok(()) => serde_json::json!({
            "code": "FX-I030",
            "level": "info",
            "component": "fablex-cosave",
            "message": "Co-save written",
            "path": sidecar.to_string_lossy(),
        }),
        Err(err) => {
            let msg = format!("Co-save write failed: {err}");
            push_cosave_notice(
                rt,
                "FX-E403",
                None,
                crate::notices::NoticeSeverity::Error,
                msg.clone(),
            );
            serde_json::json!({
                "code": "FX-E403",
                "level": "error",
                "component": "fablex-cosave",
                "message": msg,
                "path": sidecar.to_string_lossy(),
            })
        }
    };
    rt.log(&line.to_string());
    crate::runtime_log::flush_active();
    result.map_err(|e| e.to_string())?;
    rt.finished_saves.insert(key, now_hash);
    rt.rejected_captures.remove(&path_key(save_path));
    rt.current_save = Some(save_path.to_path_buf());
    Ok(sidecar)
}

/// A disk-only snapshot has no generation proof. Use the same pairing rules at
/// boot, after a late notification and on load. Never replace an unrelated or
/// newer destination, even when the game file falls within the adoption window.
///
/// Also returns the other co-saves of the folder, which [`Pairing::Repaired`] points into. An
/// exactly paired slot wins over all of them, so for one they are not read at all.
pub(super) fn decide_pairing(
    rt: &mut StageRuntime,
    save_path: &Path,
    save_hash: SaveHash,
    finalized: Option<CoSaveHeader>,
    pending_path: Option<&Path>,
) -> (Pairing, Vec<(PathBuf, CoSaveHeader)>) {
    if finalized.is_some_and(|own| own.save_hash == Some(save_hash)) {
        return (Pairing::Paired, Vec::new());
    }
    let folder = rt.cosave_folder();
    let own_sidecar = folder.cosave_path(save_path);
    let siblings = scan_other_cosave_headers(&folder, save_path, &own_sidecar);
    let modified = file_modified_unix_ms(save_path).ok();
    let pending = pending_path.and_then(|path| {
        modified?;
        let header = CoSaveStore::read_header_from_file(path).ok()?;
        if !header.is_pending() || header.version != fablex_sdk::COSAVE_FORMAT_VERSION {
            return None;
        }
        if let Some(old) = finalized {
            if old.save_hash.is_none()
                || old.save_hash != header.replaces
                || old.written_unix_ms > header.written_unix_ms
                || (old.lineage == header.lineage && old.checkpoint >= header.checkpoint)
            {
                return None;
            }
        }
        Some(header.to_meta())
    });
    let others: Vec<_> = siblings
        .iter()
        .map(|(_, header)| header.to_meta())
        .collect();
    let decide = |pending| {
        pairing::decide(&PairingInputs {
            save_hash,
            save_modified_unix_ms: modified.unwrap_or_default(),
            finalized: finalized.map(|header| header.to_meta()),
            pending,
            others: &others,
            clock_slack_ms: DEFAULT_CLOCK_SLACK_MS,
            max_save_delay_ms: DEFAULT_MAX_SAVE_DELAY_MS,
        })
    };
    let decision = decide(pending);
    if decision == Pairing::AdoptPending {
        // A crash loses the in-memory failed-read guard. A valid header alone
        // cannot authorize replacing a damaged or unreadable destination.
        if finalized.is_some() {
            let sidecar = own_sidecar;
            if let Err(err) = CoSaveStore::load_from_file_with_header(&sidecar)
                .and_then(|loaded| verify_selected(&sidecar, finalized, loaded))
            {
                let extension = match err {
                    CoSaveError::Io { .. } => "fablex.unread",
                    _ => "fablex.corrupt",
                };
                rt.recovery_backups.insert(path_key(&sidecar), extension);
                let msg =
                    format!("Cannot validate destination. Pending co-save left unbound: {err}");
                rt.log(
                    &serde_json::json!({
                        "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                        "message": msg,
                        "path": sidecar.to_string_lossy(),
                    })
                    .to_string(),
                );
                push_cosave_notice(
                    rt,
                    "FX-E403",
                    None,
                    crate::notices::NoticeSeverity::Error,
                    msg,
                );
                return (decide(None), siblings);
            }
        }
        // Detect a damaged payload early so we can fall back to stale policy
        // before the checked binder revalidates its own read.
        if let Some(path) = pending_path {
            if let Err(err) = CoSaveStore::load_from_file(path) {
                warn!(code = "FX-E403", "Ignoring damaged pending co-save: {err}");
                return (decide(None), siblings);
            }
        }
    }
    (decision, siblings)
}

/// Headers of every co-save except `own_sidecar`, in a stable order, reading at most 160 bytes
/// per file. Also looks next to the game save, where test versions kept co-saves.
pub(super) fn scan_other_cosave_headers(
    folder: &CoSaveFolder,
    save_path: &Path,
    own_sidecar: &Path,
) -> Vec<(PathBuf, CoSaveHeader)> {
    #[cfg(test)]
    SAVE_WORK.with_borrow_mut(|work| work.scans += 1);
    let mut paths = folder.cosaves();
    paths.retain(|path| path != own_sidecar);
    let beside = save_path.parent().and_then(|dir| fs::read_dir(dir).ok());
    let mut old: Vec<PathBuf> = beside
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(fablex_sdk::COSAVE_EXTENSION))
                && p.is_file()
        })
        .collect();
    old.sort();
    paths.extend(old);
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        #[cfg(test)]
        SAVE_WORK.with_borrow_mut(|work| work.sibling_reads += 1);
        if let Ok(hdr) = CoSaveStore::read_header_from_file(&path) {
            out.push((path, hdr));
        }
    }
    out
}

pub(super) fn bind_preserved(
    rt: &mut StageRuntime,
    record: &PendingSaveRecord,
    hash: SaveHash,
) -> Result<CoSaveHeader, String> {
    // Recheck after validating the pending payload, including an initially absent destination.
    if !record.files_match() {
        return Err("Pending co-save or destination changed before binding.".into());
    }
    let quarantining =
        rt.recovery_backups.get(&path_key(&record.sidecar_path)) == Some(&"fablex.corrupt");
    let write_started = Instant::now();
    preserve_before_write(rt, &record.sidecar_path)?;
    if !quarantining {
        let lineage = record.pending_header.lineage;
        keep_other_playthrough(&rt.cosave_folder(), &record.sidecar_path, lineage);
        rotate_cosave_backups(&record.sidecar_path, rt.boot_cfg.cosave_backup_count);
    }
    let bound = pairing::bind_pending_file_checked(
        &record.pending_path,
        &record.sidecar_path,
        hash,
        &record.pending_header,
        if quarantining {
            None
        } else {
            record.previous_sidecar.as_ref()
        },
    )
    .map_err(|err| err.to_string());
    log_slow_write("co-save", &record.sidecar_path, write_started.elapsed());
    bound
}

pub(super) fn verify_selected(
    path: &Path,
    expected: Option<CoSaveHeader>,
    (actual, store): (CoSaveHeader, CoSaveStore),
) -> Result<CoSaveStore, CoSaveError> {
    if expected.is_some_and(|header| header != actual) {
        return Err(CoSaveError::Io {
            path: path.to_owned(),
            source: std::io::Error::other("Selected co-save changed before its body was read"),
        });
    }
    Ok(store)
}

/// Loads `source_path` with retry, turning I/O or body-corruption failures into the standard
/// `FX-E403` fallback so a bad co-save never blocks loading a game save.
pub(super) fn load_chosen_cosave(
    rt: &mut StageRuntime,
    source_path: &Path,
    expected: Option<CoSaveHeader>,
    intended_state: PairingState,
    success_line: serde_json::Value,
) -> (CoSaveStore, bool, PairingState, serde_json::Value) {
    match load_cosave_with_retry(source_path)
        .and_then(|loaded| verify_selected(source_path, expected, loaded))
    {
        Ok(store) => {
            rt.recovery_backups.remove(&path_key(source_path));
            (store, true, intended_state, success_line)
        }
        Err(CoSaveError::Io { source, .. }) => {
            rt.recovery_backups
                .insert(path_key(source_path), "fablex.unread");
            (
                CoSaveStore::new(),
                false,
                PairingState::Fresh,
                serde_json::json!({
                    "code": "FX-E403",
                    "level": "error",
                    "component": "fablex-cosave",
                    "message": format!("Co-save could not be read. Starting empty this session: {source}"),
                    "path": source_path.to_string_lossy(),
                }),
            )
        }
        Err(err) => corrupt_cosave(rt, source_path, err),
    }
}

pub(super) fn corrupt_cosave(
    rt: &mut StageRuntime,
    path: &Path,
    err: CoSaveError,
) -> (CoSaveStore, bool, PairingState, serde_json::Value) {
    rt.recovery_backups.insert(path_key(path), "fablex.corrupt");
    let mut line = serde_json::json!({
        "code": "FX-E403", "level": "error", "component": "fablex-cosave",
        "path": path.to_string_lossy(),
    });
    match preserve_before_write(rt, path) {
        Ok(kept) => {
            line["message"] =
                format!("Co-save corrupt, moved aside and starting empty: {err}").into();
            line["moved_to"] = kept.map(|kept| kept.to_string_lossy().into_owned()).into();
        }
        Err(reason) => {
            line["message"] = format!("Co-save corrupt, starting empty: {err}. {reason}").into()
        }
    }
    (CoSaveStore::new(), false, PairingState::Fresh, line)
}

/// The game loaded `save_path`: chooses the matching co-save using SHA-256 content pairing
/// (`pairing::decide`), replaces the in-memory co-save, then fires `HookPoint::SaveLoad`,
/// `fablex.game.loaded` (including `"pairing"`), and Lua `on_load`.
///
/// A corrupt sidecar is quarantined when possible and an empty store is used, so a
/// bad file never blocks loading the game. If the path does not identify a readable game save,
/// the previous world is retired and new co-save writes pause until a known load.
/// During no-mods recovery only the world transition is applied. No sidecar is read.
pub fn notify_game_loaded(save_path: &Path) -> Result<(), String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-loaded");
    }
    // This direct load follows every event already in the queue.
    apply_lifecycle_batch(rt, true);
    if rt.in_recovery() {
        retire_outgoing_world(rt);
        return Ok(());
    }
    game_loaded_locked(rt, Some(save_path)).inspect_err(|e| {
        log_lifecycle_error(rt, crate::lifecycle::LifecycleKind::Loaded, e);
    })
}

pub(super) fn detach_cosave(rt: &mut StageRuntime) {
    rt.awaiting_save_path = true;
    rt.current_save = None;
    if let Some(live) = &rt.live {
        // Replace the shared contents for both native and script readers. Keep
        // disabled mods suspended until a known load can revalidate their schemas.
        *live.cosave.lock().unwrap_or_else(|e| e.into_inner()) = live.empty_store.clone();
        live.script_host.set_cosave_pairing(PairingState::Fresh);
    }
}

const SEVERAL_SAVES_READ: &str = "The game read more than one save file during the load, so it is unknown which one it loaded. Co-save writes paused until a load identifies the save file. Set path_arg on game.load_game, or narrow save_folder.files in the ID table.";

pub(super) fn paused_save_error(rt: &StageRuntime) -> String {
    let message =
        "Co-save writes paused after an unidentified load. Load a save with a readable path to resume.";
    rt.log(
        &serde_json::json!({
            "code": "FX-W060", "level": "warn", "component": "fablex-lifecycle",
            "message": message,
        })
        .to_string(),
    );
    if !rt.pause_noticed.swap(true, Ordering::AcqRel) {
        push_cosave_notice(
            rt,
            "FX-W060",
            None,
            crate::notices::NoticeSeverity::Warn,
            "The data of your mods is not being saved, because FableExt could not tell which save you loaded. Load a save again to resume.",
        );
    }
    message.to_owned()
}

pub(super) fn begin_world_load(rt: &StageRuntime) {
    if let Some(live) = &rt.live {
        // Lease release callbacks still see the outgoing co-save. Retire any
        // world work they schedule before the incoming world's hooks run.
        live.native_plugins.bind_current_thread();
        live.script_host.reset_actor_state();
        live.script_host.begin_world_load();
        live.native_plugins.begin_world_load();
    }
}

pub(super) fn retire_outgoing_world(rt: &mut StageRuntime) {
    begin_world_load(rt);
    advance_save_generation(rt);
}

/// Applies a load that the hook on the game's load function reported. Without a path from the
/// hook, the save is the one save file that the game has read since the function was entered.
fn hooked_load(rt: &mut StageRuntime, path: Option<&Path>) -> Result<(), String> {
    use fablex_bridge_api::SavesRead;
    rt.save_found_by_reading = path.is_none();
    if path.is_some() {
        return game_loaded_locked(rt, path);
    }
    match fablex_bridge_api::level0_save_observer().saves_read() {
        SavesRead::One(read) => game_loaded_locked(rt, Some(&read)),
        SavesRead::None => game_loaded_locked(rt, None),
        SavesRead::Several => {
            let _ = game_loaded_locked(rt, None);
            Err(SEVERAL_SAVES_READ.into())
        }
    }
}

/// Settles a load without a path once its world is ready, before mods are told so. The game may
/// have read the save only after its load function returned, or may have read another one too.
fn settle_load(rt: &mut StageRuntime) {
    use fablex_bridge_api::SavesRead;
    let observer = fablex_bridge_api::level0_save_observer();
    let read = observer.saves_read();
    observer.stop_watching_load();
    if !std::mem::take(&mut rt.save_found_by_reading) {
        return;
    }
    let result = match read {
        SavesRead::One(path) if rt.awaiting_save_path => game_loaded_locked(rt, Some(&path)),
        SavesRead::Several if !rt.awaiting_save_path => {
            detach_cosave(rt);
            Err(SEVERAL_SAVES_READ.into())
        }
        _ => Ok(()),
    };
    if let Err(e) = result {
        log_lifecycle_error(rt, crate::lifecycle::LifecycleKind::Loaded, &e);
    }
}

pub(super) fn game_loaded_locked(rt: &mut StageRuntime, path: Option<&Path>) -> Result<(), String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    retire_outgoing_world(rt);
    // Only an explicit slot can identify what was read. Even a paired
    // sidecar for the newest file may belong to a different world.
    let Some(save_path) = path.filter(|p| crate::lifecycle::is_game_save_name(p) && p.is_file())
    else {
        detach_cosave(rt);
        return Err("Load path unknown. Co-save writes paused until a load identifies the save file. Check path_arg on game.load_game and save_folder in the ID table.".into());
    };
    let Some(save_hash) = hash_file_on_worker(save_path.to_path_buf()) else {
        detach_cosave(rt);
        return Err("Unable to read the loaded save file. Co-save writes paused. Check file access and load the save again.".into());
    };
    let folder = rt.cosave_folder();
    let sidecar = folder.cosave_path(save_path);
    let pending_path = folder.pending_path(save_path);
    let key = path_key(save_path);
    let left_pending = pending_path.is_file();
    let interrupted = if left_pending
        && retirement_started(&pending_path)
        && rt
            .pending_saves
            .get(&key)
            .is_none_or(|record| record.generation.is_none())
    {
        rt.pending_saves.remove(&key);
        if let Err(err) = archive_leftover_pending(rt, &pending_path) {
            rt.log(
                &serde_json::json!({
                    "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                    "message": err, "path": pending_path.to_string_lossy(),
                })
                .to_string(),
            );
        }
        None
    } else if let Some(record) = rt.pending_saves.remove(&key) {
        Some(record)
    } else if !rt.finished_saves.contains_key(&key) && pending_path.is_file() {
        PendingSaveRecord::from_disk(&folder, save_path).ok()
    } else {
        None
    };

    let had_pending = interrupted.is_some() || left_pending;
    let mut slot_header = None;
    let (store, had_cosave, pairing_state, line) = {
        let mut sidecar_io_err: Option<std::io::Error> = None;
        let mut sidecar_corrupt_err: Option<CoSaveError> = None;
        let finalized_header = match CoSaveStore::read_header_from_file(&sidecar) {
            Ok(hdr) => Some(hdr),
            Err(CoSaveError::Io { ref source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                None
            }
            Err(CoSaveError::Io { source, .. }) => {
                sidecar_io_err = Some(source);
                None
            }
            Err(err) => {
                sidecar_corrupt_err = Some(err);
                None
            }
        };
        // Pairing can select a sibling even when this destination failed to read.
        if sidecar_io_err.is_some() {
            rt.recovery_backups
                .insert(path_key(&sidecar), "fablex.unread");
        } else if sidecar_corrupt_err.is_some() {
            rt.recovery_backups
                .insert(path_key(&sidecar), "fablex.corrupt");
        }
        let eligible = interrupted.as_ref().is_some_and(|record| {
            if sidecar_io_err.is_some()
                || sidecar_corrupt_err.is_some()
                || (record.generation.is_none() && rt.pre_recovery(&record.pending_header))
                || !record.can_recover()
            {
                return false;
            }
            if pairing::finalize(record.replaces, Some(save_hash)) == Finalize::Discard {
                // A paired load can arrive before the completion notification.
                // Never leave its cancelled snapshot eligible for a later write.
                if let Err(err) = record.discard_unchanged() {
                    warn!(
                        code = "FX-W060",
                        "Could not retire unchanged pending co-save: {err}"
                    );
                }
                return false;
            }
            true
        });
        let (decision, siblings) = decide_pairing(
            rt,
            save_path,
            save_hash,
            finalized_header,
            eligible.then_some(pending_path.as_path()),
        );

        if matches!(decision, Pairing::Paired | Pairing::Stale { .. }) {
            slot_header = finalized_header;
        }
        // Another session's snapshot that does not fit now could fit a later save by accident.
        // Keep it for a damaged destination, which the player may repair.
        if eligible
            && decision != Pairing::AdoptPending
            && interrupted
                .as_ref()
                .is_some_and(|record| record.generation.is_none())
            && !rt.recovery_backups.contains_key(&path_key(&sidecar))
        {
            if let Err(err) = archive_leftover_pending(rt, &pending_path) {
                warn!(code = "FX-W060", "{err}");
            }
        }

        match decision {
            Pairing::Paired => load_chosen_cosave(
                rt,
                &sidecar,
                finalized_header,
                PairingState::Paired,
                serde_json::json!({
                    "code": "FX-I031",
                    "level": "info",
                    "component": "fablex-cosave",
                    "message": "Co-save loaded",
                    "pairing": "paired",
                    "path": sidecar.to_string_lossy(),
                }),
            ),
            Pairing::Repaired { index } => {
                let matched_path = &siblings[index].0;
                load_chosen_cosave(
                    rt,
                    matched_path,
                    Some(siblings[index].1),
                    PairingState::Repaired,
                    serde_json::json!({
                        "code": "FX-I034",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": format!(
                            "Co-save re-paired by save content from '{}'",
                            matched_path.display()
                        ),
                        "pairing": "repaired",
                        "path": matched_path.to_string_lossy(),
                        "slot_sidecar": sidecar.to_string_lossy(),
                    }),
                )
            }
            Pairing::AdoptPending => match interrupted
                .as_ref()
                .ok_or_else(|| "Missing pending selection".to_owned())
                .and_then(|record| {
                    protect_recovery_sidecar(rt, save_path, &sidecar)?;
                    bind_preserved(rt, record, save_hash)
                }) {
                Ok(bound) => load_chosen_cosave(
                    rt,
                    &sidecar,
                    Some(bound),
                    PairingState::Adopted,
                    serde_json::json!({
                        "code": "FX-I035",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": "Adopted and bound pending co-save from interrupted save",
                        "pairing": "adopted",
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
                Err(err) => (
                    CoSaveStore::new(),
                    false,
                    PairingState::Fresh,
                    serde_json::json!({
                        "code": "FX-E403",
                        "level": "error",
                        "component": "fablex-cosave",
                        "message": format!("Failed to adopt pending co-save; starting empty: {err}"),
                        "path": pending_path.to_string_lossy(),
                    }),
                ),
            },
            Pairing::Stale { checkpoint } => match rt.boot_cfg.cosave_on_unpaired {
                UnpairedPolicy::Warn => load_chosen_cosave(
                    rt,
                    &sidecar,
                    finalized_header,
                    PairingState::Stale,
                    serde_json::json!({
                        "code": "FX-W036",
                        "level": "warn",
                        "component": "fablex-cosave",
                        "message": "Co-save hash does not match this save's bytes; loaded stale co-save",
                        "pairing": "stale",
                        "action": "warn",
                        "checkpoint": checkpoint,
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
                UnpairedPolicy::StartEmpty => (
                    CoSaveStore::new(),
                    false,
                    PairingState::Fresh,
                    serde_json::json!({
                        "code": "FX-W036",
                        "level": "warn",
                        "component": "fablex-cosave",
                        "message": "Co-save hash does not match this save's bytes; starting empty per [cosave] on_unpaired = \"start_empty\"",
                        "pairing": "fresh",
                        "action": "start_empty",
                        "checkpoint": checkpoint,
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
            },
            Pairing::Fresh => {
                if let Some(source) = sidecar_io_err {
                    (
                        CoSaveStore::new(),
                        false,
                        PairingState::Fresh,
                        serde_json::json!({
                            "code": "FX-E403",
                            "level": "error",
                            "component": "fablex-cosave",
                            "message": format!("Co-save could not be read. Starting empty this session: {source}"),
                            "path": sidecar.to_string_lossy(),
                        }),
                    )
                } else if let Some(err) = sidecar_corrupt_err {
                    corrupt_cosave(rt, &sidecar, err)
                } else {
                    (
                        CoSaveStore::new(),
                        false,
                        PairingState::Fresh,
                        serde_json::json!({
                            "code": "FX-I031",
                            "level": "info",
                            "component": "fablex-cosave",
                            "message": "Save has no co-save; starting empty",
                            "pairing": "fresh",
                            "path": sidecar.to_string_lossy(),
                        }),
                    )
                }
            }
        }
    };

    if had_pending {
        if pairing_state == PairingState::Adopted && had_cosave {
            rt.finished_saves.insert(key, Some(save_hash));
        } else {
            record_skipped_save(rt, save_path, key, Some(save_hash));
        }
    }
    rt.log(&line.to_string());
    if let Some(code) = line.get("code").and_then(serde_json::Value::as_str) {
        let msg = line
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Co-save alert");
        match code {
            "FX-E403" => push_cosave_notice(
                rt,
                "FX-E403",
                None,
                crate::notices::NoticeSeverity::Error,
                msg,
            ),
            "FX-W036" => push_cosave_notice(
                rt,
                "FX-W036",
                None,
                crate::notices::NoticeSeverity::Warn,
                msg,
            ),
            _ => {}
        }
    }
    let mut store = store;
    if pairing_state == PairingState::Stale {
        // This data may belong to another playthrough that used the same slot. Write on as a
        // new one, so that the next save keeps the co-save it came from.
        store.set_lineage(0);
        store.ensure_lineage();
    }
    if had_cosave {
        // A failed read, sibling repair or intentionally empty load never
        // authorizes replacement of this slot's original co-save.
        if rt.recovery_boundary.is_some() {
            rt.recovery_source = slot_header.map(|header| (path_key(save_path), header));
        }
        let load_site = fablex_bridge_api::breadcrumbs::intern_site("cosave.load");
        let cur_frame = fablex_bridge_api::breadcrumbs::current_frame();
        for mod_id in store.mods_with_data() {
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: fablex_bridge_api::breadcrumbs::mod_index(&mod_id),
                    site: load_site,
                    frame: cur_frame,
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
        }
    }
    // Rule 10 (F-25): if a loaded save carries data from a higher `cosave.schema` version
    // than the installed mod, disable that mod for this save and keep its data parked.
    let installed_schemas: BTreeMap<String, u32> = rt
        .resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .map(|m| {
            (
                m.mod_id.clone(),
                m.manifest.cosave.map_or(1, |c| c.schema.max(1)),
            )
        })
        .collect();
    let downgrades = store.check_schema_downgrades(&installed_schemas);
    let mut save_disabled = BTreeSet::new();
    for dg in &downgrades {
        save_disabled.insert(dg.mod_id.clone());
        let msg = format!(
            "Save contains co-save schema v{} for mod '{}', which is newer than installed schema v{}; disabled for this save and kept its data parked",
            dg.saved_schema, dg.mod_id, dg.installed_schema
        );
        rt.log(
            &serde_json::json!({
                "code": "FX-E409",
                "level": "error",
                "component": "fablex-cosave",
                "mod_id": dg.mod_id,
                "saved_schema": dg.saved_schema,
                "installed_schema": dg.installed_schema,
                "message": msg,
            })
            .to_string(),
        );
        push_cosave_notice(
            rt,
            "FX-E409",
            Some(dg.mod_id.clone()),
            crate::notices::NoticeSeverity::Error,
            msg,
        );
    }
    rt.cosave_disabled_mods = save_disabled.clone();
    for line in reconcile_content_ids(rt, &store.content_ids()) {
        rt.log(&line);
    }
    rt.current_save = Some(save_path.to_path_buf());
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    rt.boot_cfg.apply_cosave_limits(&mut store);
    store.set_journal_enabled(true);
    store.clear_journal();
    *live.cosave.lock().unwrap_or_else(|e| e.into_inner()) = store;
    rt.awaiting_save_path = false;
    rt.pause_noticed.store(false, Ordering::Release);
    live.script_host.set_cosave_pairing(pairing_state);
    live.script_host.set_save_disabled_mods(save_disabled);
    // Mods whose declarative co-save migration failed are now save-disabled too: keep their
    // data parked and never stamp their new schema version over unmigrated data on save.
    let migration_disabled = live.script_host.save_disabled_mods();
    rt.cosave_disabled_mods.extend(migration_disabled);
    // Migrations can suspend additional owners. Only restore eligible items,
    // before load callbacks run and without holding the store lock across bridge calls.
    rt.unrestored_items.clear();
    rt.inventory_untrusted = false;
    if let Some(persistence) = rt.persistence() {
        let mut rows = live
            .cosave
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .isolated_mod_items();
        rows.retain(|id, _| {
            id.split_once(':').is_some_and(|(owner, _)| {
                installed_schemas.contains_key(owner) && !rt.cosave_disabled_mods.contains(owner)
            })
        });
        match fablex_bridge_api::content::restore_isolated_rows(persistence, rows) {
            Ok(parked) => rt
                .unrestored_items
                .extend(parked.into_iter().map(|item| item.id)),
            Err(error) => return Err(rt.inventory_error(error)),
        }
        rt.defer_inventory_capture = false;
    } else {
        rt.defer_inventory_capture = true;
    }
    let payload = serde_json::json!({
        "save_path": save_path.to_string_lossy(),
        "had_cosave": had_cosave,
        "pairing": pairing_state.as_str(),
    });
    let mut load_ctx = HookContext::new(HookPoint::SaveLoad);
    load_ctx.data.insert(
        "save_path".to_owned(),
        fablex_bridge_api::HookValue::String(save_path.to_string_lossy().into_owned()),
    );
    load_ctx.data.insert(
        "had_cosave".to_owned(),
        fablex_bridge_api::HookValue::Bool(had_cosave),
    );
    load_ctx.data.insert(
        "pairing".to_owned(),
        fablex_bridge_api::HookValue::String(pairing_state.as_str().to_owned()),
    );
    live.script_host
        .dispatch_hook(&HookPoint::SaveLoad, &mut load_ctx);
    rt.bridge.dispatch_hook(HookPoint::SaveLoad, &mut load_ctx);
    let _ = live
        .script_host
        .event_bus()
        .emit(TOPIC_GAME_LOADED, &payload);
    let _ = live.script_host.dispatch_lifecycle_global("on_load", None);
    drain_script_logs_and_diagnostics_locked(rt);
    crate::runtime_log::flush_active();
    Ok(())
}

// Return the exact paths protected by new receipts. An explicitly ordered
// save after the last resolved load in this batch can supersede its own receipt.
pub(super) fn capture_level0_writes(rt: &mut StageRuntime, ambiguous: bool) -> BTreeSet<PathBuf> {
    let mut skipped = BTreeSet::new();
    // Level 0 save-folder trigger (F-27): drain write opens classified by the zero-alloc
    // `CreateFileW` / `RedirectPolicy` observer under `[lifecycle] save_dir` and kick off a
    // pending snapshot even when no `game.save_game` function hook is installed.
    for (kind, path) in fablex_bridge_api::level0_save_observer().drain_events() {
        if kind != fablex_bridge_api::SaveFileEventKind::Write {
            continue;
        }
        // Hash only previously rejected slots, once per observation.
        let observed_hash = if let Some(rejected) = rt.rejected_captures.get_mut(&path_key(&path)) {
            let Some(hash) = rejected.state.distinct_observation(&path, ambiguous) else {
                continue;
            };
            Some(hash)
        } else {
            None
        };
        if !ambiguous && rt.awaiting_save_path {
            reject_capture(
                rt,
                &path,
                RejectionState::Observer(
                    observed_hash.or_else(|| hash_file_on_worker(path.clone())),
                ),
            );
            paused_save_error(rt);
            continue;
        }
        if ambiguous {
            let key = path_key(&path);
            if !rt
                .pending_saves
                .get(&key)
                .is_some_and(|rec| rec.generation.is_some())
            {
                let unresolved =
                    fs::symlink_metadata(rt.cosave_folder().pending_path(&path)).is_ok();
                let hash = observed_hash.or_else(|| hash_file_on_worker(path.clone()));
                // An old sidecar receipt cannot identify an unreadable write.
                // Only a new receipt may yield to this batch's ordered Saved.
                let fresh = !rt
                    .finished_saves
                    .get(&key)
                    .is_some_and(|prior| hash.is_none() || *prior == hash);
                if fresh || hash.is_none() || unresolved {
                    record_skipped_save(rt, &path, key, hash);
                }
                if fresh && !unresolved {
                    skipped.insert(path_key(&path));
                }
            }
            rt.log(&serde_json::json!({
                "code": "FX-W060", "level": "warn", "component": "fablex-lifecycle",
                "message": "Skipped Level 0 co-save capture: a load occurred before the write could be attributed to a world.",
                "path": path.to_string_lossy(),
            }).to_string());
            continue;
        }
        if !rt
            .pending_saves
            .get(&path_key(&path))
            .is_some_and(|rec| rec.is_live(rt))
        {
            let existing_hash =
                CoSaveStore::read_header_from_file(&rt.cosave_folder().cosave_path(&path))
                    .ok()
                    .and_then(|h| h.save_hash);
            if let Err(err) = game_saving_locked_with_replaces(rt, &path, existing_hash) {
                reject_capture(
                    rt,
                    &path,
                    RejectionState::Observer(
                        observed_hash.or_else(|| hash_file_on_worker(path.clone())),
                    ),
                );
                let lifecycle_error = rt.inventory_untrusted;
                let message = if lifecycle_error {
                    err
                } else {
                    format!("Level 0 co-save capture failed: {err} Check folder permissions and archive unresolved pending files and backups together before retrying.")
                };
                rt.log(
                    &serde_json::json!({
                        "code": if lifecycle_error { "FX-W060" } else { "FX-E403" },
                        "level": if lifecycle_error { "warn" } else { "error" },
                        "component": "fablex-cosave",
                        "path": path.to_string_lossy(), "message": message,
                    })
                    .to_string(),
                );
                if !lifecycle_error {
                    push_cosave_notice(
                        rt,
                        "FX-E403",
                        None,
                        crate::notices::NoticeSeverity::Error,
                        message,
                    );
                }
            }
        }
    }
    skipped
}

// The engine has already switched worlds, even though the queued load has
// not reached Lua yet. Never run live save callbacks or sweep outgoing actors.
pub(super) fn finish_before_queued_load(rt: &mut StageRuntime, path: &Path) -> Result<(), String> {
    let key = path_key(path);
    let Some(mut record) = rt.pending_saves.remove(&key) else {
        let hash = hash_file_on_worker(path.to_path_buf());
        record_skipped_save(rt, path, key, hash);
        return Err(
            "Save preceded a queued load without a captured snapshot. Co-save skipped.".into(),
        );
    };
    if record.is_live(rt) {
        record.retired_stat = file_stat_key(path);
    }
    finish_pending_snapshot(rt, record).map(|_| ())
}

/// Applies lifecycle events queued by the game hooks since the last frame
/// (`game.world_loaded`, `game.save_game`, `game.load_game`), in order.
pub(super) fn apply_lifecycle_events_locked(rt: &mut StageRuntime) {
    apply_lifecycle_batch(rt, false);
}

pub(super) fn apply_lifecycle_batch(rt: &mut StageRuntime, followed_by_load: bool) {
    use crate::lifecycle::{LifecycleKind, ID_WORLD_LOADED};

    let events = crate::lifecycle::drain_events();
    let last_load = if followed_by_load {
        Some(events.len())
    } else {
        events
            .iter()
            .rposition(|ev| ev.kind == LifecycleKind::Loaded)
    };
    if rt.in_recovery() {
        // Preserve world boundaries without touching the save folder, even on exit.
        let _ = crate::lifecycle::drain_failed_saves();
        for (index, ev) in events.into_iter().enumerate() {
            match ev.kind {
                LifecycleKind::Loaded => retire_outgoing_world(rt),
                LifecycleKind::WorldLoaded if last_load.is_none_or(|load| index > load) => {
                    fire_world_ready_locked(rt, &format!("hook:{ID_WORLD_LOADED}"))
                }
                LifecycleKind::WorldLoaded | LifecycleKind::Saved => {}
            }
        }
        return;
    }
    let mut skipped = capture_level0_writes(rt, last_load.is_some());
    if last_load.is_some() {
        // The engine already switched inventories. Even a failure or completion
        // drained before Loaded must not restore old items into it. Keep the
        // snapshots and advance each generation only at its own load event.
        for rec in rt.pending_saves.values_mut() {
            rec.stripped_mod_items.clear();
        }
    }
    for failed in crate::lifecycle::drain_failed_saves() {
        if let Some(path) = &failed.path {
            let key = path_key(path);
            // A path alone cannot cancel an earlier world's snapshot.
            let live = rt
                .pending_saves
                .get(&key)
                .is_some_and(|rec| rec.is_live(rt) && path_key(&rec.save_path) == path_key(path));
            if let Some(mut rec) = live.then(|| rt.pending_saves.remove(&key)).flatten() {
                rec.restore_items(rt);
                if rec.files_match() {
                    let _ = fs::remove_file(&rec.pending_path);
                }
                record_skipped_save(rt, path, key, hash_file_on_worker(path.clone()));
            }
        }
        rt.log(
            &serde_json::json!({
                "level": "warn",
                "component": "fablex-lifecycle",
                "id": crate::lifecycle::ID_SAVE_GAME,
                "return_value": failed.raw_return,
                "path": failed.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "message": "Game save function reported failure; skipping on_save and co-save write",
            })
            .to_string(),
        );
    }

    for (index, ev) in events.into_iter().enumerate() {
        let before_load = last_load.is_some_and(|load| index < load);
        let result = match ev.kind {
            LifecycleKind::WorldLoaded => {
                if !before_load {
                    settle_load(rt);
                    fire_world_ready_locked(rt, &format!("hook:{ID_WORLD_LOADED}"));
                }
                continue;
            }
            LifecycleKind::Loaded if before_load => {
                // Retire every generation in order so intervening save completions
                // still use their captured snapshots. The engine is already in
                // the final world, so never restore or run hooks for this slot.
                retire_outgoing_world(rt);
                detach_cosave(rt);
                continue;
            }
            LifecycleKind::Loaded => hooked_load(rt, ev.path.as_deref()),
            LifecycleKind::Saved => {
                let path = ev
                    .path
                    .filter(|path| !path.as_os_str().is_empty())
                    .or_else(|| {
                        let (dir, files) = rt.save_folder()?;
                        crate::lifecycle::newest_save_in(&dir, files.as_deref())
                    });
                match path {
                    None => Err("Save path unknown. Co-save skipped. Set path_arg on game.save_game or save_folder in the ID table.".into()),
                    Some(path) if before_load => {
                        skipped.remove(&path_key(&path));
                        finish_before_queued_load(rt, &path)
                    }
                    Some(path) => {
                        if !rt.awaiting_save_path && skipped.remove(&path_key(&path)) {
                            // Only this batch's fresh ambiguous observation can
                            // yield to an explicitly ordered post-load save.
                            rt.finished_saves.remove(&path_key(&path));
                            rt.rejected_captures.remove(&path_key(&path));
                        }
                        game_saved_locked(rt, &path).map(|_| ())
                    }
                }
            }
        };
        if let Err(e) = result {
            log_lifecycle_error(rt, ev.kind, &e);
        }
    }
}

pub(super) fn log_lifecycle_error(
    rt: &StageRuntime,
    kind: crate::lifecycle::LifecycleKind,
    error: &str,
) {
    rt.log(
        &serde_json::json!({
            "code": "FX-W060",
            "level": "warn",
            "component": "fablex-lifecycle",
            "message": format!("Lifecycle event failed: {error}"),
            "id": kind.id(),
        })
        .to_string(),
    );
}

/// What the calling thread asked the disk for, so tests can hold the save path to it.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SaveWork {
    /// Whole-file hashes of game saves.
    pub hashes: usize,
    /// Scans for other co-saves.
    pub scans: usize,
    /// Headers read by those scans.
    pub sibling_reads: usize,
}

#[cfg(test)]
thread_local! {
    pub(crate) static SAVE_WORK: std::cell::RefCell<SaveWork> = std::cell::RefCell::default();
    pub(crate) static HASH_DELAY: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
    pub(crate) static DURING_SAVE_HASH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    pub(crate) static AFTER_PENDING_SYNC: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    pub(crate) static FAIL_BACKUPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static FAIL_NEXT_BACKUP_LINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static BEFORE_BODY_RETRY: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    pub(crate) static FAILED_BODY_READS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Reads a co-save, retrying briefly on I/O errors (scanners and sync tools hold files open).
pub(super) fn load_cosave_with_retry(
    sidecar: &Path,
) -> Result<(CoSaveHeader, CoSaveStore), CoSaveError> {
    let mut attempt = 0;
    loop {
        let read = || {
            #[cfg(test)]
            if FAILED_BODY_READS.get() > 0 {
                FAILED_BODY_READS.set(FAILED_BODY_READS.get() - 1);
                return Err(CoSaveError::Io {
                    path: sidecar.to_owned(),
                    source: std::io::ErrorKind::PermissionDenied.into(),
                });
            }
            CoSaveStore::load_from_file_with_header(sidecar)
        };
        match read() {
            Err(CoSaveError::Io { .. }) if attempt < 3 => {
                #[cfg(test)]
                if let Some(swap) = BEFORE_BODY_RETRY.take() {
                    swap(sidecar);
                }
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }
            other => return other,
        }
    }
}

#[test]
pub(super) fn selected_cosave_disappearing_before_body_read_is_not_a_successful_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.fablex");
    CoSaveStore::new().save_to_file(&path).unwrap();
    CoSaveStore::read_header_from_file(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        load_cosave_with_retry(&path),
        Err(CoSaveError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound
    ));
}

#[test]
pub(super) fn link_or_copy_backup_falls_back_to_copy_without_overwriting_existing() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("slot.fablex");
    let backup = dir.path().join("slot.fablex.unread");
    fs::write(&src, b"original-cosave-bytes").unwrap();

    // Simulate a filesystem where hard_link returns Unsupported (FAT32/exFAT/sync folder).
    FAIL_NEXT_BACKUP_LINK.set(true);
    link_or_copy_backup(&src, &backup).expect("copy fallback should succeed");
    assert!(!FAIL_NEXT_BACKUP_LINK.get());
    assert_eq!(fs::read(&backup).unwrap(), b"original-cosave-bytes");

    // Must never overwrite an existing backup even when hard_link is unsupported.
    fs::write(&src, b"newer-bytes").unwrap();
    FAIL_NEXT_BACKUP_LINK.set(true);
    let err = link_or_copy_backup(&src, &backup).expect_err("existing backup must not be replaced");
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(fs::read(&backup).unwrap(), b"original-cosave-bytes");
}
